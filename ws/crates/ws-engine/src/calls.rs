//! Tool calls, as local models write them.
//!
//! An API hands over its model's calls apart from the text. A local model only
//! writes text, so its calls are found in it: between `<tool_call>` tags
//! (Qwen, Hermes), or as bare JSON (Llama 3.1 and later). Its thinking, if it
//! shows any, is told apart the same way.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use ws_context::backend::{BackendEvent, StopReason};

/// How a model writes a call, which its chat template shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallStyle {
    /// `<tool_call>{"name": …, "arguments": {…}}</tool_call>`, any number.
    Tagged,
    /// `{"name": …, "parameters": {…}}`, and nothing after it.
    Bare,
}

const CALL: &str = "<tool_call>";
const CALL_END: &str = "</tool_call>";
const THINK: &str = "<think>";
const THINK_END: &str = "</think>";
const PYTHON: &str = "<|python_tag|>";

/// Tags that may be single tokens the tokenizer hides as special. They are
/// kept in the text, for this module to read.
pub(crate) const TAGS: [&str; 5] = [CALL, CALL_END, THINK, THINK_END, PYTHON];

/// What may start a bare call.
const BARE: [&str; 4] = [PYTHON, "{\"name\"", "{ \"name\"", "{\"type\""];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Within {
    Text,
    Thinking,
    Call,
}

/// Turns the text of one reply into what a backend reports: text, thinking and
/// calls.
#[derive(Debug)]
pub struct ReplyReader {
    style: Option<CallStyle>,
    /// The tools on offer, which tell a bare call from other JSON.
    tools: Vec<String>,
    within: Within,
    /// Some of the answer is out: a `<think>` after that is the model writing
    /// about one.
    begun: bool,
    /// Text not passed on yet: it may be the start of a tag, or is in a call.
    held: String,
    calls: usize,
}

impl ReplyReader {
    /// `style` is `None` when no tools were offered; `thinking` when the prompt
    /// already opened the model's thinking.
    #[must_use]
    pub fn new(style: Option<CallStyle>, tools: Vec<String>, thinking: bool) -> Self {
        Self {
            style,
            tools,
            within: if thinking {
                Within::Thinking
            } else {
                Within::Text
            },
            begun: thinking,
            held: String::new(),
            calls: 0,
        }
    }

    /// One event from the engine, as the events it comes to.
    pub fn read(&mut self, event: BackendEvent) -> Vec<BackendEvent> {
        let mut out = Vec::new();
        match event {
            BackendEvent::TextDelta(text) => {
                self.held.push_str(&text);
                while self.step(&mut out) {}
            }
            BackendEvent::Error(_) => {
                self.finish(&mut out);
                out.push(event);
            }
            BackendEvent::Done { stop_reason } => {
                // A call cut short by Stop is not one to run.
                let cut_short = self.within == Within::Call && stop_reason == StopReason::Cancelled;
                if !cut_short {
                    self.finish(&mut out);
                }
                let called = self.calls > 0 && stop_reason == StopReason::EndTurn;
                out.push(BackendEvent::Done {
                    stop_reason: if called {
                        StopReason::ToolUse
                    } else {
                        stop_reason
                    },
                });
            }
            other => out.push(other),
        }
        out
    }

    /// Pass on what is certain. True if it got past a tag, so there may be more.
    fn step(&mut self, out: &mut Vec<BackendEvent>) -> bool {
        let mut tags: Vec<&str> = match (self.within, self.style) {
            (Within::Text, Some(CallStyle::Tagged)) => vec![CALL],
            (Within::Text, Some(CallStyle::Bare)) => BARE.to_vec(),
            (Within::Text, None) => Vec::new(),
            (Within::Thinking, _) => vec![THINK_END],
            (Within::Call, Some(CallStyle::Tagged)) => vec![CALL_END],
            // A bare call ends with the reply.
            (Within::Call, _) => return false,
        };
        if self.within == Within::Text && !self.begun {
            tags.push(THINK);
        }
        let found = tags
            .iter()
            .filter_map(|tag| self.held.find(tag).map(|at| (at, *tag)))
            // Thinking comes first, or not at all.
            .filter(|(at, tag)| *tag != THINK || self.held[..*at].trim().is_empty())
            .min_by_key(|(at, _)| *at);
        let Some((at, tag)) = found else {
            if self.within != Within::Call {
                let sure = self.held.len() - unsure(&self.held, &tags);
                let text: String = self.held.drain(..sure).collect();
                self.pass(text, out);
            }
            return false;
        };
        let before: String = self.held.drain(..at).collect();
        let bare = self.style == Some(CallStyle::Bare) && BARE.contains(&tag);
        if !bare || tag == PYTHON {
            self.held.drain(..tag.len());
        }
        if self.within == Within::Call {
            self.call(&before, out);
        } else {
            self.pass(before, out);
        }
        self.within = match tag {
            THINK => Within::Thinking,
            THINK_END | CALL_END => Within::Text,
            _ => Within::Call,
        };
        true
    }

    fn pass(&mut self, text: String, out: &mut Vec<BackendEvent>) {
        if text.is_empty() {
            return;
        }
        if self.within == Within::Thinking {
            out.push(BackendEvent::ReasoningDelta(text));
        } else {
            self.begun |= !text.trim().is_empty();
            out.push(BackendEvent::TextDelta(text));
        }
    }

    /// The reply is over: what is held is a call, or only looked like one.
    fn finish(&mut self, out: &mut Vec<BackendEvent>) {
        let held = std::mem::take(&mut self.held);
        match (self.within, self.style) {
            (Within::Call, Some(CallStyle::Bare)) => match self.bare_calls(&held) {
                Some(calls) => calls.into_iter().for_each(|c| self.report(c, out)),
                None => out.push(BackendEvent::TextDelta(held)),
            },
            // Its closing tag never came; the call may be whole all the same.
            (Within::Call, _) => self.call(&held, out),
            _ => self.pass(held, out),
        }
        self.within = Within::Text;
    }

    /// Calls written one after another, if that is all `text` is and each is
    /// to a tool on offer. Anything else is JSON the user asked for.
    fn bare_calls(&self, text: &str) -> Option<Vec<Call>> {
        let mut calls = Vec::new();
        let mut rest = text.trim();
        while !rest.is_empty() {
            let (call, after) = Call::read(rest)?;
            if !self.tools.contains(&call.name) {
                return None;
            }
            calls.push(call);
            rest = after.trim_start_matches(|c: char| c.is_whitespace() || c == ';' || c == ',');
        }
        (!calls.is_empty()).then_some(calls)
    }

    /// What stood between the tags. One that cannot be read is passed on with
    /// its arguments as they are: the model is told they are not JSON, and can
    /// try again.
    fn call(&mut self, text: &str, out: &mut Vec<BackendEvent>) {
        let text = text.trim();
        let call = Call::read(text).map(|(call, _)| call).or_else(|| {
            let after = text.split_once("\"name\"")?.1;
            let name = after.split('"').nth(1)?.to_owned();
            let args = text.to_owned();
            Some(Call { name, args })
        });
        match call {
            Some(call) => self.report(call, out),
            None if text.is_empty() => {}
            None => out.push(BackendEvent::TextDelta(text.to_owned())),
        }
    }

    fn report(&mut self, call: Call, out: &mut Vec<BackendEvent>) {
        out.push(BackendEvent::ToolCallDelta {
            call_id: format!("call_{}", self.calls),
            name: Some(call.name),
            args_delta: call.args,
        });
        self.calls += 1;
    }
}

/// How many bytes at the end of `text` may be the start of one of `tags`.
fn unsure(text: &str, tags: &[&str]) -> usize {
    let starts = |tag: &&str| {
        (1..tag.len().min(text.len() + 1))
            .rev()
            .find(|n| text.ends_with(&tag[..*n]))
    };
    tags.iter().filter_map(starts).max().unwrap_or(0)
}

#[derive(Debug, PartialEq)]
struct Call {
    name: String,
    /// JSON.
    args: String,
}

impl Call {
    /// The call `text` starts with, and what follows it.
    fn read(text: &str) -> Option<(Self, &str)> {
        if let Some((value, used)) = first_value(text) {
            return Some((Self::from_value(value)?, &text[used..]));
        }
        // Small models leave line breaks as they are inside a string, above
        // all in a file they write, or forget to close the last brace.
        let mut mended = escape_breaks(text);
        for _ in 0..3 {
            if let Some((value, _)) = first_value(&mended) {
                return Some((Self::from_value(value)?, ""));
            }
            mended.push('}');
        }
        None
    }

    fn from_value(mut value: Value) -> Option<Self> {
        let name = value.get("name")?.as_str()?.to_owned();
        let args = ["arguments", "parameters"]
            .iter()
            .find_map(|key| value.get_mut(*key).map(Value::take));
        let args = match args {
            None | Some(Value::Null) => "{}".to_owned(),
            // Written as a string that holds the JSON.
            Some(Value::String(json)) => json,
            Some(args) => args.to_string(),
        };
        Some(Self { name, args })
    }
}

/// The JSON value `text` starts with, and how many bytes it takes.
fn first_value(text: &str) -> Option<(Value, usize)> {
    let mut values = serde_json::Deserializer::from_str(text).into_iter::<Value>();
    let value = values.next()?.ok()?;
    Some((value, values.byte_offset()))
}

/// `json` with the control characters inside its strings escaped.
fn escape_breaks(json: &str) -> String {
    let mut out = String::with_capacity(json.len() + 16);
    let (mut in_string, mut escaped) = (false, false);
    for c in json.chars() {
        match c {
            '\n' if in_string => out.push_str("\\n"),
            '\r' if in_string => out.push_str("\\r"),
            '\t' if in_string => out.push_str("\\t"),
            _ => out.push(c),
        }
        if c == '"' && !escaped {
            in_string = !in_string;
        }
        escaped = c == '\\' && !escaped;
    }
    out
}

#[cfg(test)]
mod tests {
    // Tests may unwrap and expect: a panic is the failure report.
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    /// What a reply comes to, however it is cut into pieces: its text, its
    /// thinking, its calls and why it stopped.
    fn read(
        style: Option<CallStyle>,
        reply: &str,
    ) -> (String, String, Vec<(String, String)>, bool) {
        let mut seen = None;
        for size in [1, 3, 7, reply.len().max(1)] {
            let tools = vec!["read_file".to_owned(), "write_file".to_owned()];
            let mut reader = ReplyReader::new(style, tools, false);
            let chars: Vec<char> = reply.chars().collect();
            let mut events: Vec<BackendEvent> = chars
                .chunks(size)
                .flat_map(|c| reader.read(BackendEvent::TextDelta(c.iter().collect())))
                .collect();
            events.extend(reader.read(BackendEvent::Done {
                stop_reason: StopReason::EndTurn,
            }));
            let (mut text, mut thinking, mut calls) = (String::new(), String::new(), Vec::new());
            let mut used_tools = false;
            for event in events {
                match event {
                    BackendEvent::TextDelta(t) => text.push_str(&t),
                    BackendEvent::ReasoningDelta(t) => thinking.push_str(&t),
                    BackendEvent::ToolCallDelta {
                        call_id,
                        name,
                        args_delta,
                    } => {
                        assert_eq!(call_id, format!("call_{}", calls.len()));
                        calls.push((name.unwrap(), args_delta));
                    }
                    BackendEvent::Done { stop_reason } => {
                        used_tools = stop_reason == StopReason::ToolUse;
                    }
                    other => panic!("{other:?}"),
                }
            }
            let this = (text, thinking, calls, used_tools);
            if let Some(before) = &seen {
                assert_eq!(&this, before, "in pieces of {size}");
            }
            seen = Some(this);
        }
        seen.unwrap()
    }

    fn call(name: &str, args: &str) -> (String, String) {
        (name.to_owned(), args.to_owned())
    }

    #[test]
    fn tagged_calls_are_told_from_the_text_around_them() {
        let reply = "I will look.\n<tool_call>\n{\"name\": \"read_file\", \"arguments\": {\"path\": \"a.rs\"}}\n</tool_call>\n<tool_call>\n{\"name\": \"list\", \"arguments\": {}}\n</tool_call>";
        let (text, _, calls, used) = read(Some(CallStyle::Tagged), reply);
        assert_eq!(text.trim(), "I will look.");
        assert_eq!(
            calls,
            [call("read_file", r#"{"path":"a.rs"}"#), call("list", "{}")]
        );
        assert!(used);
    }

    #[test]
    fn bare_calls_are_told_from_other_json() {
        let one = r#"{"name": "read_file", "parameters": {"path": "a.rs"}}"#;
        let expected = call("read_file", r#"{"path":"a.rs"}"#);
        for reply in [
            one.to_owned(),
            format!("<|python_tag|>{one}"),
            format!("\n\n{one}"),
        ] {
            let (text, _, calls, used) = read(Some(CallStyle::Bare), &reply);
            assert_eq!(text.trim(), "", "{reply}");
            assert_eq!(calls, std::slice::from_ref(&expected), "{reply}");
            assert!(used);
        }
        let (text, _, calls, _) =
            read(Some(CallStyle::Bare), &format!("Let me see.\n{one}; {one}"));
        assert_eq!(text, "Let me see.\n");
        assert_eq!(calls, [expected.clone(), expected]);

        // JSON the user asked for, and a name that is no tool.
        for reply in [
            r#"{"name": "Ada", "born": 1815}"#,
            r#"{"type": "circle"}"#,
            &format!("Write it like this: {one} and you are done."),
        ] {
            let (text, _, calls, used) = read(Some(CallStyle::Bare), reply);
            assert_eq!(text, reply);
            assert!(calls.is_empty() && !used, "{reply}");
        }
    }

    #[test]
    fn a_call_a_small_model_got_slightly_wrong_still_works() {
        let tagged = |body: &str| read(Some(CallStyle::Tagged), &format!("<tool_call>{body}"));
        let content = r#"{"content":"a\n\tb \"c\"\n","path":"x"}"#;
        for body in [
            // Real line breaks in a string, no closing tag.
            "{\"name\": \"write_file\", \"arguments\": {\"path\": \"x\", \"content\": \"a\n\tb \\\"c\\\"\n\"}}",
            // A brace short.
            r#"{"name": "write_file", "arguments": {"path": "x", "content": "a\n\tb \"c\"\n"}"#,
            // One too many, and the arguments as a string.
            r#"{"name": "write_file", "arguments": "{\"content\":\"a\\n\\tb \\\"c\\\"\\n\",\"path\":\"x\"}"}}"#,
        ] {
            let (text, _, calls, _) = tagged(body);
            assert_eq!(text, "", "{body}");
            let [(name, args)] = &calls[..] else {
                panic!("{calls:?}")
            };
            assert_eq!(name, "write_file");
            let same = |s: &str| serde_json::from_str::<Value>(s).unwrap();
            assert_eq!(same(args), same(content), "{body}");
        }
        // Past mending: it goes on, for the model to hear what is wrong.
        let (_, _, calls, used) = tagged(r#"{"name": "write_file", "arguments": {"path": x"#);
        assert!(calls[0].0 == "write_file" && used);
        assert!(serde_json::from_str::<Value>(&calls[0].1).is_err());
    }

    #[test]
    fn thinking_is_kept_apart() {
        for style in [None, Some(CallStyle::Tagged), Some(CallStyle::Bare)] {
            let (text, thinking, calls, _) =
                read(style, "<think>\nhm, {\"name\"\n</think>Yes < no.");
            assert_eq!(text, "Yes < no.");
            assert_eq!(thinking, "\nhm, {\"name\"\n");
            assert!(calls.is_empty());
        }
        // One the answer mentions is part of it.
        let about = "Models write <think> first.";
        assert_eq!(read(None, about).0, about);
        // One the prompt opened.
        let mut reader = ReplyReader::new(None, Vec::new(), true);
        let events = reader.read(BackendEvent::TextDelta("hm</think>Yes".to_owned()));
        let (hm, yes) = ("hm".to_owned(), "Yes".to_owned());
        assert_eq!(
            events,
            [
                BackendEvent::ReasoningDelta(hm),
                BackendEvent::TextDelta(yes)
            ]
        );
    }

    #[test]
    fn with_no_tools_on_offer_nothing_is_taken_for_a_call() {
        let reply = r#"<tool_call>{"name": "read_file"}</tool_call>"#;
        assert_eq!(read(None, reply).0, reply);
    }

    #[test]
    fn a_call_cut_short_by_stop_does_not_run() {
        let mut reader = ReplyReader::new(Some(CallStyle::Tagged), Vec::new(), false);
        let start = r#"<tool_call>{"name": "write_file", "arguments": {"path": "x""#;
        assert!(
            reader
                .read(BackendEvent::TextDelta(start.to_owned()))
                .is_empty()
        );
        let stop_reason = StopReason::Cancelled;
        let done = reader.read(BackendEvent::Done { stop_reason });
        assert_eq!(done.len(), 1, "{done:?}");
    }
}
