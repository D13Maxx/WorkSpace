//! Our forward pass against `candle_transformers`' reference models, on tiny
//! files with random weights: the same file must give the same logits.

// Tests may unwrap and expect: a panic is the failure report.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use candle_core::quantized::gguf_file::{Content, Value};
use candle_core::quantized::{GgmlDType, QTensor, gguf_file};
use candle_core::{Device, Tensor};
use candle_transformers::models::{quantized_llama, quantized_qwen2, quantized_qwen3};
use std::fs::File;
use std::path::PathBuf;
use ws_engine::transformer::Transformer;

const VOCAB: usize = 96;
const EMBED: usize = 64;
const HEADS: usize = 4;
const KV_HEADS: usize = 2;
const FFN: usize = 128;
const CAP: usize = 64;
const PROMPT: [u32; 12] = [5, 17, 90, 3, 3, 41, 66, 8, 12, 77, 20, 1];

/// A small model file, which a test can change before it is written.
struct Tiny {
    architecture: &'static str,
    metadata: Vec<(String, Value)>,
    tensors: Vec<(String, QTensor)>,
    seed: u64,
}

impl Tiny {
    fn new(architecture: &'static str) -> Self {
        let mut t = Self {
            architecture,
            metadata: vec![(
                "general.architecture".into(),
                Value::String(architecture.into()),
            )],
            tensors: Vec::new(),
            seed: 1,
        };
        // The reference works out Qwen3's positions in 16 bits without this.
        t.metadata.push(("general.dtype".into(), Value::U32(0)));
        // Qwen3's heads are not the embedding split between them.
        let head = if architecture == "qwen3" { 32 } else { 16 };
        for (key, n) in [
            ("block_count", 2),
            ("context_length", 128),
            ("embedding_length", EMBED),
            ("attention.head_count", HEADS),
            ("attention.head_count_kv", KV_HEADS),
            ("attention.key_length", head),
            ("rope.dimension_count", head),
        ] {
            t.set(key, Value::U32(n as u32));
        }
        t.set("rope.freq_base", Value::F32(10_000.0));
        t.set("attention.layer_norm_rms_epsilon", Value::F32(1e-6));

        t.random("token_embd.weight", &[VOCAB, EMBED]);
        t.random("output_norm.weight", &[EMBED]);
        t.random("output.weight", &[VOCAB, EMBED]);
        for layer in 0..2 {
            let name = |part: &str| format!("blk.{layer}.{part}");
            t.random(&name("attn_norm.weight"), &[EMBED]);
            t.random(&name("ffn_norm.weight"), &[EMBED]);
            for (part, out) in [
                ("attn_q", HEADS * head),
                ("attn_k", KV_HEADS * head),
                ("attn_v", KV_HEADS * head),
            ] {
                t.random(&name(&format!("{part}.weight")), &[out, EMBED]);
                if architecture == "qwen2" {
                    t.random(&name(&format!("{part}.bias")), &[out]);
                }
            }
            t.random(&name("attn_output.weight"), &[EMBED, HEADS * head]);
            if architecture == "qwen3" {
                t.random(&name("attn_q_norm.weight"), &[head]);
                t.random(&name("attn_k_norm.weight"), &[head]);
            }
            t.random(&name("ffn_gate.weight"), &[FFN, EMBED]);
            t.random(&name("ffn_up.weight"), &[FFN, EMBED]);
            t.random(&name("ffn_down.weight"), &[EMBED, FFN]);
        }
        t
    }

    fn set(&mut self, key: &str, value: Value) {
        let key = format!("{}.{key}", self.architecture);
        self.metadata.push((key, value));
    }

    /// Around 1 for a list of numbers (a norm), around 0 for a table.
    fn random(&mut self, name: &str, shape: &[usize]) {
        let middle = if shape.len() == 1 { 1.0 } else { 0.0 };
        let values: Vec<f32> = (0..shape.iter().product())
            .map(|_| {
                self.seed = self
                    .seed
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1);
                middle + ((self.seed >> 40) as f32 / 16_777_216.0 - 0.5) * 0.6
            })
            .collect();
        let kind = if shape.len() == 1 {
            GgmlDType::F32
        } else {
            GgmlDType::Q8_0
        };
        self.add(
            name,
            Tensor::from_vec(values, shape, &Device::Cpu).unwrap(),
            kind,
        );
    }

    fn add(&mut self, name: &str, tensor: Tensor, kind: GgmlDType) {
        let tensor = QTensor::quantize(&tensor, kind).unwrap();
        self.tensors.push((name.to_owned(), tensor));
    }

    fn write(&self) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tiny.gguf");
        let metadata: Vec<_> = self.metadata.iter().map(|(k, v)| (k.as_str(), v)).collect();
        let tensors: Vec<_> = self.tensors.iter().map(|(k, v)| (k.as_str(), v)).collect();
        gguf_file::write(&mut File::create(&path).unwrap(), &metadata, &tensors).unwrap();
        (dir, path)
    }

    fn ours(&self) -> Transformer {
        let (_dir, path) = self.write();
        let info = ws_engine::inspect(&path).unwrap();
        ws_engine::gguf::require_supported(&info).unwrap();
        let (content, mut file) = open(&path);
        Transformer::from_gguf(&info, &content, &mut file, CAP, &Device::Cpu).unwrap()
    }
}

fn open(path: &PathBuf) -> (Content, File) {
    let mut file = File::open(path).unwrap();
    (Content::read(&mut file).unwrap(), file)
}

fn logits(model: &mut Transformer, tokens: &[u32], at: usize) -> Vec<f32> {
    model.forward(tokens, at).unwrap().to_vec1().unwrap()
}

fn assert_same(ours: &[f32], theirs: &[f32], what: &str) {
    assert_eq!(ours.len(), theirs.len(), "{what}");
    let size = theirs.iter().fold(0f32, |m, x| m.max(x.abs()));
    assert!(size > 0.01, "{what}: nothing to compare");
    for (i, (a, b)) in ours.iter().zip(theirs).enumerate() {
        assert!(
            (a - b).abs() < size * 1e-3,
            "{what}, token {i}: {a} against {b}"
        );
    }
}

/// The reference's logits for the prompt, then for two tokens one at a time.
fn reference(architecture: &str, path: &PathBuf) -> Vec<Vec<f32>> {
    let (content, mut file) = open(path);
    let device = Device::Cpu;
    let steps = [
        (&PROMPT[..10], 0),
        (&PROMPT[10..11], 10),
        (&PROMPT[11..], 11),
    ];
    let run = |forward: &mut dyn FnMut(&Tensor, usize) -> candle_core::Result<Tensor>| {
        steps
            .iter()
            .map(|(tokens, at)| {
                let input = Tensor::new(*tokens, &device).unwrap().unsqueeze(0).unwrap();
                let out = forward(&input, *at).unwrap();
                out.flatten_all().unwrap().to_vec1().unwrap()
            })
            .collect()
    };
    match architecture {
        "llama" => {
            let mut m =
                quantized_llama::ModelWeights::from_gguf(content, &mut file, &device).unwrap();
            run(&mut |x, at| m.forward(x, at))
        }
        "qwen2" => {
            let mut m =
                quantized_qwen2::ModelWeights::from_gguf(content, &mut file, &device).unwrap();
            run(&mut |x, at| m.forward(x, at))
        }
        _ => {
            let mut m =
                quantized_qwen3::ModelWeights::from_gguf(content, &mut file, &device).unwrap();
            run(&mut |x, at| m.forward(x, at))
        }
    }
}

#[test]
fn every_architecture_answers_as_the_reference_does() {
    for architecture in ["llama", "qwen2", "qwen3"] {
        let tiny = Tiny::new(architecture);
        let (_dir, path) = tiny.write();
        let theirs = reference(architecture, &path);
        let mut model = tiny.ours();
        for (i, (from, to)) in [(0, 10), (10, 11), (11, 12)].into_iter().enumerate() {
            let ours = logits(&mut model, &PROMPT[from..to], from);
            assert_same(&ours, &theirs[i], &format!("{architecture}, step {i}"));
        }
    }
}

#[test]
fn reading_in_pieces_or_again_from_the_middle_changes_nothing() {
    for architecture in ["llama", "qwen3"] {
        let tiny = Tiny::new(architecture);
        let whole = logits(&mut tiny.ours(), &PROMPT, 0);

        let mut model = tiny.ours();
        logits(&mut model, &PROMPT[..5], 0);
        logits(&mut model, &PROMPT[5..9], 5);
        assert_same(&logits(&mut model, &PROMPT[9..], 9), &whole, "in pieces");

        // Another ending was read meanwhile: an edited message, or a retry.
        logits(&mut model, &[60, 61, 62, 63, 64, 65, 66, 67, 68], 7);
        assert_same(&logits(&mut model, &PROMPT[7..], 7), &whole, "read again");
    }
}

#[test]
fn a_model_without_an_output_table_uses_its_embedding() {
    let mut tiny = Tiny::new("llama");
    tiny.tensors.retain(|(name, _)| name != "output.weight");
    let (_dir, path) = tiny.write();
    let theirs = reference("llama", &path);
    let mut model = tiny.ours();
    assert_same(&logits(&mut model, &PROMPT[..10], 0), &theirs[0], "tied");
}

/// Llama 3.1 and later store a divisor for each frequency; others name one
/// factor for all. Divisors of 1 change nothing, and the same divisor
/// everywhere is the same as linear scaling by it.
#[test]
fn rotary_scaling_is_applied() {
    let ask = |change: &dyn Fn(&mut Tiny)| {
        let mut tiny = Tiny::new("llama");
        change(&mut tiny);
        logits(&mut tiny.ours(), &PROMPT, 0)
    };
    let divide = |by: f32| {
        move |t: &mut Tiny| {
            let all = Tensor::from_vec(vec![by; 8], 8, &Device::Cpu).unwrap();
            t.add("rope_freqs.weight", all, GgmlDType::F32);
        }
    };
    let plain = ask(&|_| ());
    assert_same(&ask(&divide(1.0)), &plain, "by one");
    let by_four = ask(&divide(4.0));
    let linear = ask(&|t| {
        t.set("rope.scaling.type", Value::String("linear".into()));
        t.set("rope.scaling.factor", Value::F32(4.0));
    });
    assert_same(&by_four, &linear, "linear");
    let apart = plain
        .iter()
        .zip(&by_four)
        .any(|(a, b)| (a - b).abs() > 0.01);
    assert!(apart, "the scaling did nothing");
}

#[test]
fn what_does_not_fit_is_an_error() {
    let mut model = Tiny::new("llama").ours();
    assert!(model.forward(&[], 0).is_err());
    assert!(model.forward(&PROMPT, CAP - 3).is_err(), "past the context");
    assert!(model.forward(&[VOCAB as u32], 0).is_err(), "no such token");
}
