//! Command records written by `hook.bash` and read by the guide.
//!
//! Each record is seven fields split by US (0x1f) and ended by RS (0x1e):
//! shell pid, history number, exit status, PIPESTATUS, time entered (epoch
//! seconds), working directory, command text.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

pub const FIELD_SEP: char = '\u{1f}';
pub const RECORD_END: u8 = 0x1e;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandEvent {
    pub shell_pid: u32,
    pub history_number: u64,
    pub status: i32,
    /// One status per pipeline stage (`ls | grep x` → `[0, 1]`).
    pub pipe_status: Vec<i32>,
    /// When the command was typed, from bash's history timestamps.
    pub entered_at: u64,
    pub cwd: String,
    /// May span several lines.
    pub command: String,
}

/// Parses every complete record in `buf`. Returns the events and how many
/// bytes were used: anything after the last record end is a record still being
/// written and is left for the next read. Malformed records are skipped.
pub fn parse_records(buf: &[u8]) -> (Vec<CommandEvent>, usize) {
    let Some(last_end) = buf.iter().rposition(|&b| b == RECORD_END) else {
        return (Vec::new(), 0);
    };
    let events = buf[..last_end]
        .split(|&b| b == RECORD_END)
        .filter_map(parse_record)
        .collect();
    (events, last_end + 1)
}

fn parse_record(record: &[u8]) -> Option<CommandEvent> {
    let text = String::from_utf8_lossy(record);
    let mut fields = text.splitn(7, FIELD_SEP);
    let shell_pid = fields.next()?.parse().ok()?;
    let history_number = fields.next()?.parse().ok()?;
    let status = fields.next()?.parse().ok()?;
    let pipe_status = fields
        .next()?
        .split_whitespace()
        .filter_map(|s| s.parse().ok())
        .collect();
    let entered_at = fields.next()?.parse().ok()?;
    let cwd = fields.next()?.to_string();
    let command = fields.next()?.to_string();
    Some(CommandEvent {
        shell_pid,
        history_number,
        status,
        pipe_status,
        entered_at,
        cwd,
        command,
    })
}

/// Follows the append-only events file, returning only what is new each call.
pub struct EventReader {
    path: PathBuf,
    offset: u64,
    pending: Vec<u8>,
}

impl EventReader {
    pub fn new(path: &Path) -> Self {
        Self {
            path: path.to_path_buf(),
            offset: 0,
            pending: Vec::new(),
        }
    }

    pub fn read_new(&mut self) -> anyhow::Result<Vec<CommandEvent>> {
        let mut file = match File::open(&self.path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e.into()),
        };
        // Truncated (a new guide session started): read from the top again.
        if file.metadata()?.len() < self.offset {
            self.offset = 0;
            self.pending.clear();
        }
        file.seek(SeekFrom::Start(self.offset))?;
        let mut buf = Vec::new();
        file.read_to_end(&mut buf)?;
        self.offset += buf.len() as u64;
        self.pending.extend_from_slice(&buf);

        let (events, used) = parse_records(&self.pending);
        self.pending.drain(..used);
        Ok(events)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn record(fields: &[&str]) -> Vec<u8> {
        let mut r = fields.join("\u{1f}").into_bytes();
        r.push(RECORD_END);
        r
    }

    #[test]
    fn parses_a_pipeline_record() {
        let buf = record(&[
            "4242",
            "3",
            "1",
            "0 1",
            "1733300000",
            "/home/pi",
            "ls | grep x",
        ]);
        let (events, used) = parse_records(&buf);
        assert_eq!(used, buf.len());
        assert_eq!(
            events,
            vec![CommandEvent {
                shell_pid: 4242,
                history_number: 3,
                status: 1,
                pipe_status: vec![0, 1],
                entered_at: 1733300000,
                cwd: "/home/pi".into(),
                command: "ls | grep x".into(),
            }]
        );
    }

    #[test]
    fn keeps_multiline_commands_whole() {
        let buf = record(&["1", "8", "0", "0", "1", "/tmp", "echo \"a\nb\""]);
        let (events, _) = parse_records(&buf);
        assert_eq!(events[0].command, "echo \"a\nb\"");
    }

    #[test]
    fn leaves_an_unfinished_record_for_later() {
        let mut buf = record(&["1", "1", "0", "0", "1", "/", "true"]);
        let complete = buf.len();
        buf.extend_from_slice(b"1\x1f2\x1f0");
        let (events, used) = parse_records(&buf);
        assert_eq!(events.len(), 1);
        assert_eq!(used, complete);
    }

    #[test]
    fn skips_malformed_records() {
        let mut buf = b"garbage".to_vec();
        buf.push(RECORD_END);
        buf.extend(record(&["1", "2", "0", "0", "1", "/", "pwd"]));
        let (events, _) = parse_records(&buf);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].command, "pwd");
    }

    #[test]
    fn reader_returns_only_new_events_across_partial_writes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("events");
        let mut reader = EventReader::new(&path);
        assert!(
            reader.read_new().unwrap().is_empty(),
            "missing file is empty"
        );

        let mut f = File::create(&path).unwrap();
        let first = record(&["1", "1", "0", "0", "1", "/", "ls"]);
        f.write_all(&first).unwrap();
        f.write_all(b"1\x1f2\x1f0").unwrap(); // half of the next record
        assert_eq!(reader.read_new().unwrap().len(), 1);

        f.write_all(b"\x1f0\x1f1\x1f/\x1fpwd\x1e").unwrap();
        let events = reader.read_new().unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].command, "pwd");
        assert!(reader.read_new().unwrap().is_empty());
    }

    #[test]
    fn reader_starts_over_after_truncation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("events");
        std::fs::write(
            &path,
            record(&["1", "1", "0", "0", "1", "/", "first-session"]),
        )
        .unwrap();
        let mut reader = EventReader::new(&path);
        assert_eq!(reader.read_new().unwrap().len(), 1);

        std::fs::write(&path, record(&["1", "1", "0", "0", "1", "/", "x"])).unwrap();
        let events = reader.read_new().unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].command, "x");
    }
}
