// ===== File: mllp.rs - messages in a stream of bytes =====
//
// The Minimal Lower Layer Protocol puts a byte before a message and two after it.
// What stands between two messages means nothing.

const START: u8 = 0x0B;
const END: [u8; 2] = [0x1C, 0x0D];

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a message is longer than the limit")]
pub struct TooLong;

/// A message as it goes into the stream.
pub fn frame(message: &[u8]) -> Vec<u8> {
    let mut framed = Vec::with_capacity(message.len() + 3);
    framed.push(START);
    framed.extend_from_slice(message);
    framed.extend_from_slice(&END);
    framed
}

/// Takes messages out of what a connection brings, in pieces of any size.
pub struct Frames {
    read: Vec<u8>,
    /// How far `read` was searched for the end, so a long message is not searched again
    /// with every piece of it.
    searched: usize,
    longest: usize,
}

impl Frames {
    pub fn new(longest: usize) -> Self {
        Self {
            read: Vec::new(),
            searched: 0,
            longest,
        }
    }

    pub fn push(&mut self, bytes: &[u8]) {
        self.read.extend_from_slice(bytes);
    }

    /// Whether a message has begun and has not ended yet.
    pub fn is_open(&self) -> bool {
        self.read.contains(&START)
    }

    /// The next whole message. After an error the connection has no use: nobody knows
    /// where the next message begins.
    pub fn take(&mut self) -> Result<Option<Vec<u8>>, TooLong> {
        if self.read.first() != Some(&START) {
            let start = self.read.iter().position(|byte| *byte == START);
            self.read.drain(..start.unwrap_or(self.read.len()));
            self.searched = 0;
        }
        let from = self.searched.max(1);
        let ending = self.read.get(from..).unwrap_or_default();
        let end = ending.windows(END.len()).position(|bytes| bytes == END);
        // The last byte read may already be the first one of the end.
        let length = end.map_or(self.read.len().saturating_sub(2), |end| from + end - 1);
        if length > self.longest {
            return Err(TooLong);
        }
        if end.is_none() {
            self.searched = self.read.len().saturating_sub(1);
            return Ok(None);
        }
        let mut message: Vec<u8> = self.read.drain(..length + 1 + END.len()).collect();
        message.truncate(length + 1);
        message.remove(0);
        self.searched = 0;
        Ok(Some(message))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_come_out_whole_however_the_stream_is_cut() {
        let mut stream = b"\r\n".to_vec();
        for message in ["MSH|1\r", "MSH|2\x1Cx\r", ""] {
            stream.extend(frame(message.as_bytes()));
            stream.extend(b"\n");
        }
        for size in 1..stream.len() {
            let mut frames = Frames::new(100);
            let mut messages = Vec::new();
            for piece in stream.chunks(size) {
                frames.push(piece);
                while let Some(message) = frames.take().unwrap() {
                    messages.push(String::from_utf8(message).unwrap());
                }
            }
            assert_eq!(
                messages,
                ["MSH|1\r", "MSH|2\x1Cx\r", ""],
                "pieces of {size}"
            );
            assert!(!frames.is_open());
        }
    }

    #[test]
    fn a_message_without_an_end_is_not_collected_for_ever() {
        let mut frames = Frames::new(10);
        frames.push(&[&[START], b"0123456789".as_slice()].concat());
        assert_eq!(frames.take(), Ok(None));
        assert!(frames.is_open());
        frames.push(b"xy");
        assert_eq!(frames.take(), Err(TooLong));
        // Bytes that begin no message are not kept at all.
        let mut frames = Frames::new(10);
        frames.push(&[b'x'; 5000]);
        assert_eq!(frames.take(), Ok(None));
        assert!(frames.read.is_empty());
    }
}
