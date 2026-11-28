//! `nc` (netcat) — TCP/UDP client, listener, and port scanner.

use anyhow::{bail, Context, Result};
use posixbox_common::{parse_duration, AppResult};
use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs, UdpSocket};
use std::thread;
use std::time::Duration;

pub fn run_nc(args: &[String]) -> AppResult {
    let mut listen = false;
    let mut udp = false;
    let mut zero_io = false;
    let mut verbose = false;
    let mut keep_listen = false;
    let mut timeout: Option<Duration> = None;
    let mut listen_port: Option<u16> = None;
    let mut positional: Vec<String> = Vec::new();

    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if arg == "-h" || arg == "--help" {
            println!("Usage: nc [OPTIONS] [HOST] [PORT|PORT1-PORT2]");
            println!("  -l        Listen mode for inbound connections");
            println!("  -k        Keep listening after client disconnects (with -l)");
            println!("  -p PORT   Local port number (with -l)");
            println!("  -u        Use UDP instead of TCP");
            println!("  -z        Zero-I/O mode (port scanning)");
            println!("  -v        Verbose output");
            println!("  -w SEC    Connection timeout in seconds");
            return Ok(0);
        }
        if arg.starts_with('-') && arg != "-" {
            match arg.as_str() {
                "-p" => {
                    i += 1;
                    listen_port = Some(args.get(i).context("-p requires port")?.parse()?);
                }
                "-w" => {
                    i += 1;
                    timeout = Some(parse_duration(args.get(i).context("-w requires seconds")?)?);
                }
                s if !s.starts_with("--") => {
                    for ch in s[1..].chars() {
                        match ch {
                            'l' => listen = true,
                            'u' => udp = true,
                            'z' => zero_io = true,
                            'v' => verbose = true,
                            'k' => keep_listen = true,
                            'n' | '4' | '6' => {}
                            _ => bail!("nc: invalid option '-{ch}'"),
                        }
                    }
                }
                other => bail!("nc: unrecognized option '{other}'"),
            }
        } else {
            positional.push(arg.clone());
        }
        i += 1;
    }

    if listen {
        let (bind_host, port) = match (listen_port, positional.as_slice()) {
            (Some(p), []) => ("0.0.0.0".to_string(), p),
            (Some(p), [host]) => (host.clone(), p),
            (None, [port_s]) => (
                "0.0.0.0".to_string(),
                port_s.parse().context("invalid port")?,
            ),
            (None, [host, port_s]) => (host.clone(), port_s.parse().context("invalid port")?),
            _ => bail!("nc: usage with -l: nc -l [-p PORT] [HOST] [PORT]"),
        };

        if udp {
            let sock = UdpSocket::bind((bind_host.as_str(), port))
                .with_context(|| format!("nc: cannot bind UDP {bind_host}:{port}"))?;
            if verbose {
                eprintln!("Listening on UDP {bind_host}:{port}");
            }
            let mut buf = [0u8; 65535];
            loop {
                let (n, peer) = sock.recv_from(&mut buf)?;
                if verbose {
                    eprintln!("UDP packet ({n} bytes) from {peer}");
                }
                io::stdout().write_all(&buf[..n])?;
                io::stdout().flush()?;
                if !keep_listen {
                    break;
                }
            }
            return Ok(0);
        }

        let listener = TcpListener::bind((bind_host.as_str(), port))
            .with_context(|| format!("nc: cannot bind TCP {bind_host}:{port}"))?;
        if verbose {
            eprintln!("Listening on TCP {bind_host}:{port}");
        }
        loop {
            let (stream, peer) = listener.accept()?;
            if verbose {
                eprintln!("Connection received from {peer}");
            }
            bridge_tcp(stream)?;
            if !keep_listen {
                break;
            }
        }
        return Ok(0);
    }

    if positional.len() < 2 {
        bail!("nc: specify HOST and PORT");
    }
    let host = &positional[0];
    let port_spec = &positional[1];

    if zero_io {
        let (start_p, end_p) = if let Some((a, b)) = port_spec.split_once('-') {
            (a.parse::<u16>()?, b.parse::<u16>()?)
        } else {
            let p = port_spec.parse::<u16>()?;
            (p, p)
        };
        let dur = timeout.unwrap_or(Duration::from_secs(3));
        let mut any_open = false;
        for port in start_p..=end_p {
            let addr = resolve_first(host, port)?;
            let open = if udp {
                let sock = UdpSocket::bind("0.0.0.0:0")?;
                sock.connect(addr).is_ok()
            } else {
                TcpStream::connect_timeout(&addr, dur).is_ok()
            };
            if open {
                any_open = true;
                if verbose {
                    eprintln!(
                        "Connection to {host} {port} port [{}] succeeded!",
                        if udp { "udp" } else { "tcp" }
                    );
                }
            } else if verbose {
                eprintln!("nc: connect to {host} port {port} failed");
            }
        }
        return Ok(if any_open { 0 } else { 1 });
    }

    let port: u16 = port_spec.parse().context("invalid port")?;
    let addr = resolve_first(host, port)?;

    if udp {
        let sock = UdpSocket::bind("0.0.0.0:0")?;
        sock.connect(addr)?;
        if let Some(t) = timeout {
            sock.set_read_timeout(Some(t))?;
        }
        let mut stdin_buf = Vec::new();
        io::stdin().read_to_end(&mut stdin_buf)?;
        if !stdin_buf.is_empty() {
            sock.send(&stdin_buf)?;
        }
        return Ok(0);
    }

    let stream = match timeout {
        Some(t) => TcpStream::connect_timeout(&addr, t),
        None => TcpStream::connect(addr),
    }
    .with_context(|| format!("nc: failed to connect to {host}:{port}"))?;

    if verbose {
        eprintln!("Connected to {addr}");
    }
    bridge_tcp(stream)?;
    Ok(0)
}

fn resolve_first(host: &str, port: u16) -> Result<SocketAddr> {
    (host, port)
        .to_socket_addrs()
        .with_context(|| format!("nc: cannot resolve '{host}:{port}'"))?
        .next()
        .with_context(|| format!("nc: no address found for '{host}:{port}'"))
}

fn bridge_tcp(mut stream: TcpStream) -> Result<()> {
    let mut reader = stream.try_clone()?;
    let read_thread = thread::spawn(move || -> io::Result<()> {
        let mut stdout = io::stdout();
        let mut buf = [0u8; 8192];
        loop {
            let n = reader.read(&mut buf)?;
            if n == 0 {
                break;
            }
            stdout.write_all(&buf[..n])?;
            stdout.flush()?;
        }
        Ok(())
    });

    let mut stdin = io::stdin();
    let mut buf = [0u8; 8192];
    loop {
        let n = stdin.read(&mut buf)?;
        if n == 0 {
            let _ = stream.shutdown(Shutdown::Write);
            break;
        }
        if stream.write_all(&buf[..n]).is_err() {
            break;
        }
    }

    let _ = read_thread.join();
    Ok(())
}
