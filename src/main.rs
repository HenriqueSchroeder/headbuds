mod action;
mod api;
mod bluetooth;
mod client;
mod config;
mod daemon;
mod gesture;
mod link;
mod pose;
mod protocol;
#[cfg(test)]
mod recording;
mod server;
mod web;

use std::io::{self, ErrorKind, Write};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use serde_json::Value;

use api::Request;
use client::Client;
use pose::Quat;

/// Posição da cabeça pelo Galaxy Buds4 Pro.
#[derive(Parser)]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Roda o serviço (normalmente pelo systemd)
    Daemon,
    /// Mostra o estado do serviço e do fone
    Status,
    /// Imprime os eventos ao vivo, um JSON por linha
    Watch,
    /// Marca a posição atual como "olhando para a frente"
    Center,
    /// Aprende como o fone está encaixado na orelha
    Calibrate,
    /// Abre uma página local que desenha a cabeça ao vivo
    Web {
        #[arg(long, default_value_t = 8765)]
        port: u16,
    },
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Command::Daemon => daemon::run(),
        Command::Status => status(),
        Command::Watch => watch(),
        Command::Center => {
            Client::connect()?.request(Request::Center)?;
            println!("centralizado");
            Ok(())
        }
        Command::Calibrate => calibrate(),
        Command::Web { port } => web::run(port),
    }
}

fn status() -> Result<()> {
    let status = Client::connect()?.request(Request::Status)?;
    let sensor = match status["link"].as_str() {
        Some("streaming") => "transmitindo",
        Some("waiting") => "sem sinal, veja se o fone está conectado neste computador e no ouvido",
        _ => "desligado, ninguém está usando",
    };
    let calibration =
        if status["calibrated"] == true { "feita" } else { "padrão (rode headbuds calibrate)" };
    println!("sensor: {sensor}\nprogramas ouvindo: {}", status["watchers"]);
    println!("gestos configurados: {}\ncalibração: {calibration}", status["gestures"]);
    Ok(())
}

fn watch() -> Result<()> {
    let mut client = Client::connect()?;
    client.send(Request::Watch)?;
    let mut out = io::stdout().lock();
    loop {
        match writeln!(out, "{}", client.next_line()?) {
            Err(e) if e.kind() == ErrorKind::BrokenPipe => return Ok(()),
            result => result?,
        }
    }
}

fn calibrate() -> Result<()> {
    const DURATION: Duration = Duration::from_secs(5);

    println!("Olhe para a frente, com a cabeça parada, e aperte Enter.");
    io::stdin().read_line(&mut String::new())?;
    let mut client = Client::connect()?;
    client.send(Request::Watch)?;
    let ahead = next_raw(&mut client)?;
    println!("Agora baixe a cabeça até o peito e volte. Você tem {} segundos.", DURATION.as_secs());
    let mut down = ahead;
    let end = Instant::now() + DURATION;
    while Instant::now() < end {
        let q = next_raw(&mut client)?;
        if ahead.angle_to(q) > ahead.angle_to(down) {
            down = q;
        }
    }
    client.request(Request::Calibrate { ahead, down })?;
    println!("calibrado");
    Ok(())
}

fn next_raw(client: &mut Client) -> Result<Quat> {
    loop {
        let event: Value = serde_json::from_str(&client.next_line()?)?;
        match event["type"].as_str() {
            Some("pose") => return serde_json::from_value(event["raw"].clone()).context("pose inválida"),
            Some("link") if event["state"] == "waiting" => {
                bail!("sem sinal do fone, veja se ele está conectado neste computador e no ouvido")
            }
            _ => {}
        }
    }
}
