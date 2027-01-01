//! Reading token counts out of a provider's usage object.

use serde_json::Value;

/// Take the count at `pointer` into `into`, leaving it alone when absent.
pub(crate) fn take(usage: &Value, pointer: &str, into: &mut u32) {
    if let Some(n) = usage.pointer(pointer).and_then(Value::as_u64) {
        *into = u32::try_from(n).unwrap_or(u32::MAX);
    }
}
