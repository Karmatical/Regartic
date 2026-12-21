//! LAN host server: serves the web client and runs the WebSocket game.

mod game;
mod i18n;
mod storage;
mod words;

include!(concat!(env!("OUT_DIR"), "/embedded.rs"));

use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::Arc,
};

use axum::{
    body::Body,
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        State,
    },
    http::{header, StatusCode, Uri},
    response::{IntoResponse, Response},
    routing::get,
    Router,
};
use futures_util::{SinkExt, StreamExt};
use game::Event;
use shared::{ClientMessage, ServerMessage};
use tokio::sync::mpsc;


struct AppState {
    events: mpsc::UnboundedSender<Event>,
}

enum PortChoice {
    Auto,
    Fixed(u16),
}

fn read_answer(prompt: &str) -> Option<String> {
    print!("{prompt}");
    use std::io::Write;
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    match std::io::stdin().read_line(&mut line) {
        Ok(0) => None,
        Ok(_) => Some(line.trim().to_string()),
        Err(_) => None,
    }
}

fn select_port() -> Option<PortChoice> {
    let line = read_answer("Select a port, type 0 to auto-select one avaliable: ")?;
    if line == "0" {
        return Some(PortChoice::Auto);
    }
    match line.parse::<u16>() {
        Ok(p) => Some(PortChoice::Fixed(p)),
        Err(_) => None,
    }
}

fn select_player_limit() -> Option<usize> {
    let line = read_answer("Select the player limit (2 to 20): ")?;
    match line.parse::<usize>() {
        Ok(v) if (2..=20).contains(&v) => Some(v),
        _ => None,
    }
}

#[tokio::main]
async fn main() {
    let port_choice = match select_port() {
        Some(c) => c,
        None => {
            println!("Server cancelled.");
            return;
        }
    };
    let max_players = match select_player_limit() {
        Some(l) => l,
        None => {
            println!("Server cancelled.");
            return;
        }
    };

    let (events_tx, events_rx) = mpsc::unbounded_channel::<Event>();
    tokio::spawn(game::run(events_rx, max_players));

    let state = Arc::new(AppState {
        events: events_tx,
    });

    let app = Router::new()
        .route("/ws", get(ws_handler))
        .fallback(embedded_static)
        .with_state(state);

    let bind_addr = match port_choice {
        PortChoice::Auto => SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0),
        PortChoice::Fixed(p) => SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), p),
    };
    let listener = match tokio::net::TcpListener::bind(bind_addr).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("Failed to bind {bind_addr}: {e}");
            std::process::exit(1);
        }
    };
    let port = listener.local_addr().map(|a| a.port()).unwrap_or(0);

    print_banner(port);

    if let Err(e) = axum::serve(listener, app).await {
        eprintln!("Server error: {e}");
    }
}

fn print_banner(port: u16) {
    println!();
    println!("  LAN ReGartic host is running (Ctrl+C to stop)");
    println!("  Local:   http://localhost:{port}/");
    match local_ip_address::list_afinet_netifas() {
        Ok(ifaces) => {
            let mut ips: Vec<Ipv4Addr> = ifaces
                .into_iter()
                .filter_map(|(_, ip)| match ip {
                    IpAddr::V4(v4) if !v4.is_loopback() && !v4.is_link_local() => Some(v4),
                    _ => None,
                })
                .collect();
            ips.sort();
            ips.dedup();
            for ip in ips {
                println!("  Network: http://{ip}:{port}/");
            }
        }
        Err(_) => println!("  Network: http://<your-lan-ip>:{port}/"),
    }
    println!();
    println!("  Share a Network URL with players on the same LAN / VPN.");
    println!();
}

async fn ws_handler(ws: WebSocketUpgrade, State(state): State<Arc<AppState>>) -> Response {
    ws.on_upgrade(move |socket| handle_socket(socket, state))
}

async fn handle_socket(socket: WebSocket, state: Arc<AppState>) {
    let (mut sender, mut receiver) = socket.split();

    // Wait for the client's Hello; drop the connection if it never sends one.
    let (name, avatar, client_id, password, lang) = loop {
        match receiver.next().await {
            Some(Ok(Message::Text(text))) => {
                if let Ok(ClientMessage::Hello { name, avatar, client_id, password, lang }) =
                    serde_json::from_str::<ClientMessage>(&text)
                {
                    break (name, avatar, client_id, password, lang);
                }
            }
            Some(Ok(Message::Close(_))) | None | Some(Err(_)) => return,
            Some(Ok(_)) => continue,
        }
    };

    let id = uuid::Uuid::new_v4().to_string();
    let (tx, mut rx) = mpsc::unbounded_channel::<ServerMessage>();

    let send_task = tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            let Ok(text) = serde_json::to_string(&msg) else {
                continue;
            };
            if sender.send(Message::Text(text.into())).await.is_err() {
                break;
            }
        }
    });

    let _ = state.events.send(Event::Join { id: id.clone(), name: name.clone(), avatar, client_id, password, lang, tx });
    println!("+ {name} (#{id}) joined");

    // Read loop: forward client messages until the client disconnects.
    loop {
        match receiver.next().await {
            Some(Ok(Message::Text(text))) => {
                if let Ok(msg) = serde_json::from_str::<ClientMessage>(&text) {
                    let _ = state.events.send(Event::Message { id: id.clone(), msg });
                }
            }
            Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
            Some(Ok(_)) => {}
        }
    }

    send_task.abort();
    let _ = state.events.send(Event::Leave { id: id.clone() });
    println!("- #{id} left");
}

async fn embedded_static(uri: Uri) -> Response {
    let raw = uri.path();
    let path = raw.trim_start_matches('/');

    // Determine embedded key.
    let key = if path.is_empty() {
        "web/index.html".to_string()
    } else if path.starts_with("assets/") || path.starts_with("web/") {
        path.to_string()
    } else {
        format!("web/{}", path)
    };

    if let Some(bytes) = find_embedded(&key) {
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, mime_for(&key))
            .body(Body::from(bytes))
            .unwrap();
    }

    // SPA fallback: serve index.html for non-asset routes.
    if !path.starts_with("assets/") {
        if let Some(bytes) = find_embedded("web/index.html") {
            return Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
                .body(Body::from(bytes))
                .unwrap();
        }
    }

    StatusCode::NOT_FOUND.into_response()
}

fn find_embedded(key: &str) -> Option<&'static [u8]> {
    for (k, bytes) in EMBEDDED_FILES {
        if *k == key {
            return Some(bytes);
        }
    }
    None
}

fn mime_for(path: &str) -> &'static str {
    let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" => "application/javascript; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "wasm" => "application/wasm",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "ico" => "image/x-icon",
        "mp3" => "audio/mpeg",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}
