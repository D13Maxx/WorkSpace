//! The forward pass: a decoder-only transformer as Llama, Qwen2 and Qwen3
//! files describe it.
//!
//! The three differ in small ways, and the file itself shows most of them: a
//! Qwen2 file has biases on its query, key and value projections, a Qwen3 file
//! has norms for queries and keys, and small models reuse the embedding as the
//! output. Only the rotary convention has to come from the architecture.
//!
//! `tests/forward_parity.rs` holds this to `candle_transformers`' reference
//! models, logit for logit.

use crate::gguf::{GgufInfo, ROPE_FREQS_TENSOR, RopeScaling};
use candle_core::quantized::{QMatMul, QStorage, QTensor, gguf_file};
use candle_core::{D, DType, Device, Module, Result, Tensor, bail};
use candle_nn::ops::{rms_norm, silu, softmax_last_dim};
use candle_nn::rotary_emb::{rope, rope_i};
use std::borrow::Cow;
use std::io::{Read, Seek};

/// Reads tensors out of the open file.
struct Source<'a, R> {
    content: &'a gguf_file::Content,
    reader: &'a mut R,
    device: &'a Device,
}

impl<R: Read + Seek> Source<'_, R> {
    fn tensor(&mut self, name: &str) -> Result<QTensor> {
        self.content.tensor(self.reader, name, self.device)
    }

    /// One only some architectures have.
    fn optional(&mut self, name: &str) -> Result<Option<Tensor>> {
        if !self.content.tensor_infos.contains_key(name) {
            return Ok(None);
        }
        self.tensor(name)?.dequantize(self.device).map(Some)
    }

    fn plain(&mut self, name: &str) -> Result<Tensor> {
        self.tensor(name)?.dequantize(self.device)
    }

    fn linear(&mut self, name: &str) -> Result<Linear> {
        Ok(Linear {
            weight: QMatMul::from_qtensor(self.tensor(&format!("{name}.weight"))?)?,
            bias: self.optional(&format!("{name}.bias"))?,
        })
    }
}

struct Linear {
    weight: QMatMul,
    bias: Option<Tensor>,
}

impl Linear {
    fn forward(&self, x: &Tensor) -> Result<Tensor> {
        let y = self.weight.forward(x)?;
        match &self.bias {
            Some(bias) => y.broadcast_add(bias),
            None => Ok(y),
        }
    }
}

/// Sizes every layer shares.
#[derive(Clone, Copy)]
struct Shape {
    heads: usize,
    kv_heads: usize,
    head_dim: usize,
    eps: f32,
    /// Pairs dimension i with i + d/2 (Qwen) rather than 2i with 2i + 1
    /// (Llama). The wrong one still answers fluently, and badly.
    halves: bool,
}

struct Layer {
    q: Linear,
    k: Linear,
    v: Linear,
    out: Linear,
    q_norm: Option<Tensor>,
    k_norm: Option<Tensor>,
    attn_norm: Tensor,
    gate: Linear,
    up: Linear,
    down: Linear,
    ffn_norm: Tensor,
    /// Keys and values for the whole context, `(1, kv_heads, cap, head_dim)`,
    /// written in place. What was said stays readable without copying it for
    /// each new token, and forgetting a part of it is only not reading it.
    keys: Tensor,
    values: Tensor,
}

/// Cosines and sines by position, for the positions of one forward pass.
struct Rotary {
    cos: Tensor,
    sin: Tensor,
}

impl Layer {
    fn attention(
        &self,
        x: &Tensor,
        at: usize,
        rotary: &Rotary,
        mask: Option<&Tensor>,
        s: Shape,
    ) -> Result<Tensor> {
        let (_, len, _) = x.dims3()?;
        let split = |t: Tensor, heads: usize| {
            t.reshape((1, len, heads, s.head_dim))?
                .transpose(1, 2)?
                .contiguous()
        };
        let mut q = split(self.q.forward(x)?, s.heads)?;
        let mut k = split(self.k.forward(x)?, s.kv_heads)?;
        let v = split(self.v.forward(x)?, s.kv_heads)?;
        if let (Some(qn), Some(kn)) = (&self.q_norm, &self.k_norm) {
            q = rms_norm(&q, qn, s.eps)?;
            k = rms_norm(&k, kn, s.eps)?;
        }
        let turn = if s.halves { rope } else { rope_i };
        let q = turn(&q, &rotary.cos, &rotary.sin)?;
        let k = turn(&k, &rotary.cos, &rotary.sin)?;
        self.keys.slice_set(&k, 2, at)?;
        self.values.slice_set(&v, 2, at)?;
        let keys = self.keys.narrow(2, 0, at + len)?;
        let values = self.values.narrow(2, 0, at + len)?;

        // Query heads that share a key head are put end to end, so the keys
        // need no copy for each of them.
        let shared = s.heads / s.kv_heads;
        let q = q.reshape((1, s.kv_heads, shared * len, s.head_dim))?;
        let scores = (q.matmul(&keys.t()?)? / (s.head_dim as f64).sqrt())?;
        let scores = match mask {
            Some(mask) => scores.broadcast_add(&mask.repeat((shared, 1))?)?,
            None => scores,
        };
        let y = softmax_last_dim(&scores)?
            .matmul(&values)?
            .reshape((1, s.heads, len, s.head_dim))?
            .transpose(1, 2)?
            .reshape((1, len, s.heads * s.head_dim))?;
        self.out.forward(&y)
    }

    fn feed_forward(&self, x: &Tensor) -> Result<Tensor> {
        let gated = (silu(&self.gate.forward(x)?)? * self.up.forward(x)?)?;
        self.down.forward(&gated)
    }
}

pub struct Transformer {
    /// Left as the file has it, and read a token at a time: unpacked, the
    /// embedding of a 4B Qwen alone takes over a gigabyte.
    embedding: std::sync::Arc<QTensor>,
    layers: Vec<Layer>,
    norm: Tensor,
    output: QMatMul,
    /// What each pair of dimensions turns by from one position to the next.
    frequencies: Tensor,
    shape: Shape,
    cap: usize,
    device: Device,
}

// The weights hold no useful Debug.
impl std::fmt::Debug for Transformer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Transformer")
            .field("layers", &self.layers.len())
            .field("cap", &self.cap)
            .finish_non_exhaustive()
    }
}

impl Transformer {
    /// Read the weights and set aside a cache of `cap` positions.
    ///
    /// # Errors
    /// Fails if the file lacks a tensor or a size the model needs.
    pub fn from_gguf<R: Read + Seek>(
        info: &GgufInfo,
        content: &gguf_file::Content,
        reader: &mut R,
        cap: usize,
        device: &Device,
    ) -> Result<Self> {
        let need = |value: Option<u32>, what: &str| match value {
            Some(v) if v > 0 => Ok(v as usize),
            _ => bail!("the file does not say its {what}"),
        };
        let heads = need(info.head_count, "number of attention heads")?;
        let kv_heads = need(
            info.head_count_kv.or(info.head_count),
            "number of key heads",
        )?;
        let head_dim = need(info.head_dim(), "attention head size")?;
        if heads % kv_heads != 0 {
            bail!("{heads} attention heads cannot share {kv_heads} key heads");
        }
        let shape = Shape {
            heads,
            kv_heads,
            head_dim,
            eps: info.rms_norm_eps.unwrap_or(1e-5),
            halves: info.architecture.starts_with("qwen"),
        };

        let mut from = Source {
            content,
            reader,
            device,
        };
        let embedding = std::sync::Arc::new(from.tensor("token_embd.weight")?);
        let output = if content.tensor_infos.contains_key("output.weight") {
            QMatMul::from_qtensor(from.tensor("output.weight")?)?
        } else {
            QMatMul::from_arc(embedding.clone())?
        };
        let mut layers = Vec::new();
        for i in 0..need(info.block_count, "number of layers")? {
            let p = format!("blk.{i}");
            let room = (1, kv_heads, cap, head_dim);
            layers.push(Layer {
                q: from.linear(&format!("{p}.attn_q"))?,
                k: from.linear(&format!("{p}.attn_k"))?,
                v: from.linear(&format!("{p}.attn_v"))?,
                out: from.linear(&format!("{p}.attn_output"))?,
                q_norm: from.optional(&format!("{p}.attn_q_norm.weight"))?,
                k_norm: from.optional(&format!("{p}.attn_k_norm.weight"))?,
                attn_norm: from.plain(&format!("{p}.attn_norm.weight"))?,
                gate: from.linear(&format!("{p}.ffn_gate"))?,
                up: from.linear(&format!("{p}.ffn_up"))?,
                down: from.linear(&format!("{p}.ffn_down"))?,
                ffn_norm: from.plain(&format!("{p}.ffn_norm.weight"))?,
                keys: Tensor::zeros(room, DType::F32, device)?,
                values: Tensor::zeros(room, DType::F32, device)?,
            });
        }
        let norm = from.plain("output_norm.weight")?;
        let scaling = from.optional(ROPE_FREQS_TENSOR)?;
        Ok(Self {
            embedding,
            layers,
            norm,
            output,
            frequencies: frequencies(info, head_dim, scaling, device)?,
            shape,
            cap,
            device: device.clone(),
        })
    }

    /// Run `tokens`, which follow the `at` positions already read, and return
    /// the logits for the last one. Anything read at or past `at` before is
    /// written over.
    ///
    /// # Errors
    /// Fails if the tokens do not fit the context, or a tensor operation does.
    pub fn forward(&mut self, tokens: &[u32], at: usize) -> Result<Tensor> {
        let len = tokens.len();
        if len == 0 || at + len > self.cap {
            bail!("{len} tokens at {at} do not fit a context of {}", self.cap);
        }
        let positions = Tensor::arange(at as u32, (at + len) as u32, &self.device)?
            .to_dtype(DType::F32)?
            .reshape((len, 1))?;
        let angles = positions.matmul(&self.frequencies)?;
        let rotary = Rotary {
            cos: angles.cos()?,
            sin: angles.sin()?,
        };
        let mask = (len > 1)
            .then(|| causal_mask(len, at, &self.device))
            .transpose()?;

        let mut x = self.embed(tokens)?;
        for layer in &self.layers {
            let y = rms_norm(&x, &layer.attn_norm, self.shape.eps)?;
            x = (x + layer.attention(&y, at, &rotary, mask.as_ref(), self.shape)?)?;
            let y = rms_norm(&x, &layer.ffn_norm, self.shape.eps)?;
            x = (x + layer.feed_forward(&y)?)?;
        }
        let last = x.narrow(1, len - 1, 1)?.contiguous()?;
        let last = rms_norm(&last, &self.norm, self.shape.eps)?;
        self.output.forward(&last)?.flatten_all()
    }

    fn embed(&self, tokens: &[u32]) -> Result<Tensor> {
        let (vocabulary, size) = self.embedding.shape().dims2()?;
        let all = self.embedding.data()?;
        let row = all.len() / vocabulary;
        let mut picked = Vec::with_capacity(tokens.len() * row);
        for &t in tokens {
            let start = t as usize * row;
            match all.get(start..start + row) {
                Some(bytes) => picked.extend_from_slice(bytes),
                None => bail!("token {t} is not in the model's vocabulary of {vocabulary}"),
            }
        }
        let picked = QStorage::from_data(Cow::Owned(picked), &self.device, self.embedding.dtype())?;
        QTensor::new(picked, (1, tokens.len(), size))?.dequantize(&self.device)
    }
}

/// `-inf` where a position would look at a later one, for `len` positions that
/// follow `at` read ones.
fn causal_mask(len: usize, at: usize, device: &Device) -> Result<Tensor> {
    let total = at + len;
    let mut mask = vec![0f32; len * total];
    for (i, row) in mask.chunks_mut(total).enumerate() {
        row[at + i + 1..].fill(f32::NEG_INFINITY);
    }
    Tensor::from_vec(mask, (len, total), device)
}

/// `(1, head_dim / 2)` rotary frequencies, scaled as the file asks: Llama 3.1
/// and later give a divisor for each, linear scaling one for all.
fn frequencies(
    info: &GgufInfo,
    head_dim: usize,
    factors: Option<Tensor>,
    device: &Device,
) -> Result<Tensor> {
    let base = info.rope_freq_base.unwrap_or(10_000.0);
    let all: Vec<f32> = (0..head_dim)
        .step_by(2)
        .map(|i| 1.0 / base.powf(i as f32 / head_dim as f32))
        .collect();
    let all = Tensor::new(all, device)?;
    let all = match (factors, &info.rope_scaling) {
        (Some(factors), _) => (all / factors.to_dtype(DType::F32)?)?,
        (None, Some(scaling @ RopeScaling::Declared { .. })) if scaling.is_applied() => {
            (all / f64::from(scaling.factor()))?
        }
        _ => all,
    };
    all.unsqueeze(D::Minus2)
}
