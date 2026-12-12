//! Minimal Server-Sent Events decoder (the subset the API emits).

/// Accumulates SSE lines and yields the data of each complete event.
///
/// `event`, `id` and `retry` are ignored: what an event is stands in its data.
#[derive(Debug, Default)]
pub struct Decoder {
    data: String,
    has_data: bool,
}

impl Decoder {
    /// Bytes of data held for the event not finished yet.
    pub fn pending(&self) -> usize {
        self.data.len()
    }

    /// Feeds one line (without its terminator). Returns the event's data
    /// (multi-line data joined with `\n`) when the line completes one.
    pub fn line(&mut self, line: &str) -> Option<String> {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.is_empty() {
            let data = std::mem::take(&mut self.data);
            return std::mem::take(&mut self.has_data).then_some(data);
        }
        let (field, value) = line.split_once(':').unwrap_or((line, ""));
        if field == "data" {
            if self.has_data {
                self.data.push('\n');
            }
            self.data.push_str(value.strip_prefix(' ').unwrap_or(value));
            self.has_data = true;
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::Decoder;

    #[test]
    fn decodes_events() {
        let mut d = Decoder::default();
        let stream = "event: x\r\ndata: {\"a\":1}\r\n\r\n: comment\ndata:one\ndata: two\n\n\ndata: tail";
        let events: Vec<_> = stream.split('\n').chain([""]).filter_map(|l| d.line(l)).collect();
        assert_eq!(events, ["{\"a\":1}", "one\ntwo", "tail"]);
    }
}
