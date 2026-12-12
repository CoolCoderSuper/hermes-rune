use std::ffi::OsStr;
use std::io::{self, ErrorKind, Read};
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::process::{Command, Output, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant};

use base64::{Engine, engine::general_purpose::STANDARD};
use rune::Waker;
use serde_json::{Value, json};
use tungstenite::{Message, WebSocket, client::IntoClientRequest};

const PROTOCOL: &str = "hermes-gateway-v1";

pub enum Event {
    Message(Value),
    Closed(String),
}

pub struct Outgoing {
    pub message: Value,
    pub image: Option<Arc<[u8]>>,
}

impl Outgoing {
    pub fn encode(mut self) -> Value {
        if let Some(bytes) = self.image {
            self.message["params"]["content_base64"] = Value::String(STANDARD.encode(bytes));
        }
        self.message
    }
}

pub struct Connection {
    outgoing: Sender<Outgoing>,
    pub events: Receiver<Event>,
}

impl Connection {
    #[cfg(all(test, windows))]
    pub fn for_test() -> (Self, Receiver<Outgoing>) {
        let (outgoing, commands) = mpsc::channel();
        let connection = Self {
            outgoing,
            events: mpsc::channel().1,
        };
        (connection, commands)
    }

    pub fn start(wake: Waker) -> Self {
        let (outgoing, commands) = mpsc::channel();
        let (incoming, events) = mpsc::channel();
        std::thread::spawn(move || {
            if let Err(error) = dial().and_then(|socket| run(socket, commands, &incoming, &wake)) {
                let _ = incoming.send(Event::Closed(error));
                wake();
            }
        });
        Self { outgoing, events }
    }

    pub fn send(&self, message: Outgoing) -> bool {
        self.outgoing.send(message).is_ok()
    }
}

fn run_attach(program: &OsStr) -> io::Result<Output> {
    let mut command = Command::new(program);
    if let Some(profile) = std::env::var_os("HERMES_PROFILE").filter(|p| !p.is_empty()) {
        command.arg("--profile").arg(profile);
    }
    // A newly started gateway should inherit a general-purpose working directory.
    if let Some(home) = std::env::home_dir() {
        command.current_dir(home);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    command
        .args(["gateway", "attach", "--start", "--json"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped());
    run_launcher(&mut command, Duration::from_secs(30))
}

fn run_launcher(command: &mut Command, timeout: Duration) -> io::Result<Output> {
    let mut child = command.spawn()?;
    let mut stdout = child.stdout.take().expect("launcher stdout is piped");
    let (sender, receiver) = mpsc::channel();
    // Drain concurrently so a full pipe cannot stall the child.
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = sender.send(stdout.read_to_end(&mut bytes).map(|_| bytes));
    });
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait()? {
            let stdout = receiver
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .map_err(|_| {
                    io::Error::new(ErrorKind::TimedOut, "Hermes launcher output timed out")
                })??;
            return Ok(Output {
                status,
                stdout,
                stderr: Vec::new(),
            });
        }
        if Instant::now() >= deadline {
            if child.kill().is_ok() {
                let _ = child.wait();
            }
            return Err(io::Error::new(
                ErrorKind::TimedOut,
                "Hermes launcher timed out",
            ));
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn attach_gateway() -> io::Result<Output> {
    if let Some(program) = std::env::var_os("HERMES_BIN").filter(|value| !value.is_empty()) {
        return run_attach(&program);
    }
    let result = run_attach(OsStr::new("hermes"));
    #[cfg(windows)]
    if result
        .as_ref()
        .is_err_and(|error| error.kind() == ErrorKind::NotFound)
    {
        use std::path::PathBuf;

        // Explorer can retain a PATH from before the Windows Hermes installer added its launcher.
        let homes = [
            std::env::var_os("HERMES_HOME")
                .filter(|value| !value.is_empty())
                .map(PathBuf::from),
            std::env::var_os("LOCALAPPDATA").map(|base| PathBuf::from(base).join("hermes")),
        ];
        if let Some(launcher) = homes
            .into_iter()
            .flatten()
            .map(|home| home.join("bin").join("hermes.exe"))
            .find(|launcher| launcher.is_absolute() && launcher.is_file())
        {
            return run_attach(launcher.as_os_str());
        }
    }
    result
}

fn dial() -> Result<WebSocket<TcpStream>, String> {
    let output = attach_gateway().map_err(|error| match error.kind() {
        ErrorKind::NotFound => {
            "Could not find Hermes. Install Hermes or set HERMES_BIN to its executable.".into()
        }
        _ => format!("Could not run Hermes. {error}"),
    })?;
    let descriptor: Value = serde_json::from_slice(&output.stdout)
        .map_err(|_| "Hermes did not return a gateway address. Open Hermes Desktop and retry.")?;
    if !output.status.success() {
        return Err(
            "Hermes could not attach to the local gateway. Open Hermes Desktop and retry.".into(),
        );
    }
    let mut request = text(&descriptor, "url")
        .into_client_request()
        .map_err(|_| "Hermes supplied an invalid gateway address.")?;
    let address = request.uri();
    let host: IpAddr = address
        .host()
        .unwrap_or_default()
        .trim_matches(['[', ']'])
        .parse()
        .map_err(|_| "Hermes Desktop needs a loopback gateway address.")?;
    if !host.is_loopback()
        || address.scheme_str() != Some("ws")
        || address
            .path_and_query()
            .is_none_or(|p| p.as_str() != "/api/ws")
        || address
            .authority()
            .is_some_and(|authority| authority.as_str().contains('@'))
    {
        return Err("Hermes Desktop needs a local WebSocket gateway address.".into());
    }
    let port = address
        .port_u16()
        .ok_or("Hermes supplied a gateway address without a port.")?;
    let ticket = text(&descriptor, "ticket");
    if ticket.is_empty() || text(&descriptor, "protocol") != PROTOCOL {
        return Err("Hermes did not issue a compatible gateway ticket.".into());
    }
    let protocols = format!("{PROTOCOL}, hermes-gateway-ticket.{ticket}")
        .parse()
        .map_err(|_| "Hermes issued an invalid gateway ticket.")?;
    request
        .headers_mut()
        .insert("Sec-WebSocket-Protocol", protocols);
    let stream = TcpStream::connect_timeout(&SocketAddr::new(host, port), Duration::from_secs(5))
        .map_err(|_| "Could not reach the local Hermes gateway.")?;
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .map_err(|_| "Could not set up the gateway socket.")?;
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .map_err(|_| "Could not set up the gateway socket.")?;
    let _ = stream.set_nodelay(true);
    let (mut socket, response) = tungstenite::client(request, stream)
        .map_err(|_| "The local Hermes gateway declined the WebSocket connection.")?;
    if response
        .headers()
        .get("Sec-WebSocket-Protocol")
        .is_none_or(|protocol| protocol != PROTOCOL)
    {
        return Err("The local Hermes gateway negotiated an unsupported protocol.".into());
    }
    socket
        .get_mut()
        .set_read_timeout(Some(Duration::from_millis(30)))
        .map_err(|_| "Could not set the gateway socket timeout.")?;
    Ok(socket)
}

fn run(
    mut socket: WebSocket<TcpStream>,
    commands: Receiver<Outgoing>,
    incoming: &Sender<Event>,
    wake: &Waker,
) -> Result<(), String> {
    let disconnected = || {
        "The Hermes gateway disconnected. Reconnect to check the chat before sending again."
            .to_owned()
    };
    loop {
        for _ in 0..64 {
            match commands.try_recv() {
                Ok(message) => socket
                    .send(Message::text(message.encode().to_string()))
                    .map_err(|_| disconnected())?,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    let _ = socket.close(None);
                    return Ok(());
                }
            }
        }
        match socket.read() {
            Ok(Message::Text(message)) => {
                if let Ok(message) = serde_json::from_str(message.as_str()) {
                    if incoming.send(Event::Message(message)).is_err() {
                        return Ok(());
                    }
                    wake();
                }
            }
            Ok(Message::Ping(_)) => socket.flush().map_err(|_| disconnected())?,
            Ok(Message::Close(_)) => return Err(disconnected()),
            Ok(_) => {}
            Err(tungstenite::Error::Io(error))
                if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(_) => return Err(disconnected()),
        }
    }
}

pub fn request(id: u64, method: &str, params: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
}

pub fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outgoing_image_is_encoded_in_gateway_params() {
        let command = Outgoing {
            message: request(42, "image.attach_bytes", json!({"ext":"png"})),
            image: Some(Arc::from([1, 2, 3])),
        };
        assert_eq!(
            command.encode()["params"],
            json!({"ext":"png","content_base64":"AQID"})
        );
    }

    #[test]
    fn stalled_launcher_is_terminated() {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .arg("--exact")
            .arg("gateway::tests::sleeping_launcher")
            .arg("--ignored")
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .stdin(Stdio::null());
        let error = run_launcher(&mut command, Duration::from_millis(100)).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::TimedOut);
    }

    #[test]
    #[ignore = "subprocess fixture for stalled_launcher_is_terminated"]
    fn sleeping_launcher() {
        std::thread::sleep(Duration::from_secs(5));
    }
}
