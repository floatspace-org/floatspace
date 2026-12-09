use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};

pub struct Qmp {
    io: BufReader<UnixStream>,
    pub events: Vec<Value>,
}

impl Qmp {
    pub fn connect(path: &Path) -> Result<Self> {
        let stream = UnixStream::connect(path)?;
        stream.set_read_timeout(Some(Duration::from_secs(10)))?;
        let io = BufReader::new(stream);
        let mut qmp = Self { io, events: vec![] };
        qmp.read()?;
        qmp.execute("qmp_capabilities", None)?;
        Ok(qmp)
    }

    fn read(&mut self) -> Result<Value> {
        for line in self.io.by_ref().lines() {
            let value: Value = serde_json::from_str(line?.trim())?;
            if value.get("event").is_some() {
                self.events.push(value);
            } else {
                return Ok(value);
            }
        }
        bail!("QMP connection closed")
    }

    pub fn execute(&mut self, cmd: &str, args: Option<Value>) -> Result<Value> {
        let mut request = json!({ "execute": cmd });
        if let Some(args) = args {
            request["arguments"] = args;
        }
        writeln!(self.io.get_mut(), "{request}")?;
        let reply = self.read()?;
        if let Some(error) = reply.get("error") {
            let desc = error["desc"].as_str().unwrap_or("unknown");
            bail!("QMP {cmd}: {desc}");
        }
        Ok(reply.get("return").cloned().unwrap_or(Value::Null))
    }

    pub fn status(&mut self) -> Result<String> {
        let reply = self.execute("query-status", None)?;
        let status = reply["status"]
            .as_str()
            .context("query-status reply has no status")?;
        Ok(status.to_owned())
    }

    /// Taps Shift: wakes an idle guest (display off) without typing anything.
    pub fn wake(&mut self) -> Result<()> {
        let keys = json!({"keys": [{"type": "qcode", "data": "shift"}]});
        self.execute("send-key", Some(keys)).map(drop)
    }

    pub fn powerdown(&mut self) -> Result<()> {
        self.execute("system_powerdown", None).map(drop)
    }

    pub fn pause(&mut self) -> Result<()> {
        self.execute("stop", None).map(drop)
    }

    pub fn resume(&mut self) -> Result<()> {
        self.execute("cont", None).map(drop)
    }

    pub fn quit(&mut self) -> Result<()> {
        self.execute("quit", None).map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    #[test]
    fn status_from_fake_server() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("qmp.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let replies = concat!(
                "{\"QMP\":{\"version\":{},\"capabilities\":[]}}\n",
                "{\"return\":{}}\n",
                "{\"event\":\"RESET\",\"data\":{}}\n",
                "{\"return\":{\"status\":\"running\",\"running\":true}}\n",
            );
            stream.write_all(replies.as_bytes()).unwrap();
            let mut lines = BufReader::new(stream).lines();
            let line = lines.next().unwrap().unwrap();
            assert!(line.contains("qmp_capabilities"), "{line}");
            // Keep the socket open until the client's second request arrives.
            assert!(lines.next().unwrap().unwrap().contains("query-status"));
        });
        let mut qmp = Qmp::connect(&path).unwrap();
        assert_eq!(qmp.status().unwrap(), "running");
        assert_eq!(qmp.events.len(), 1);
        server.join().unwrap();
    }
}
