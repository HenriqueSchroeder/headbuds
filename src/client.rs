//! Client side of the socket, used by the command line.

use std::io::{BufRead, BufReader, Lines, Write};
use std::os::unix::net::UnixStream;

use anyhow::{Context, Result, bail};
use serde_json::Value;

use crate::api::Request;
use crate::config;

pub struct Client {
    lines: Lines<BufReader<UnixStream>>,
    stream: UnixStream,
}

impl Client {
    pub fn connect() -> Result<Self> {
        let path = config::socket_path()?;
        let stream = UnixStream::connect(&path)
            .with_context(|| format!("o serviço headbuds não está rodando ({})", path.display()))?;
        Ok(Self { lines: BufReader::new(stream.try_clone()?).lines(), stream })
    }

    /// A second handle to the connection, to hang up from another thread.
    pub fn stream(&self) -> Result<UnixStream> {
        Ok(self.stream.try_clone()?)
    }

    pub fn send(&mut self, request: Request) -> Result<()> {
        let mut line = serde_json::to_string(&request)?;
        line.push('\n');
        self.stream.write_all(line.as_bytes())?;
        Ok(())
    }

    pub fn next_line(&mut self) -> Result<String> {
        Ok(self.lines.next().context("o serviço encerrou a conexão")??)
    }

    /// Sends a request and returns its reply, skipping any events in between.
    pub fn request(&mut self, request: Request) -> Result<Value> {
        self.send(request)?;
        loop {
            let reply: Value = serde_json::from_str(&self.next_line()?)?;
            match reply["type"].as_str() {
                Some("error") => bail!("{}", reply["message"].as_str().unwrap_or("erro desconhecido")),
                Some("ok" | "status") => return Ok(reply),
                _ => {}
            }
        }
    }
}
