# ReGartic LAN

![ReGartic logo](assets/logo.jpg)

A browser-based draw-and-guess game for your local network, built with Rust, WebAssembly and axum. One machine hosts the server; everyone else joins from a browser on the same LAN or VPN.

## How to play

1. The host starts the server and shares one of the printed network URLs.
2. Each player opens the URL, chooses a display name and optional profile picture, and joins the room.
3. The host configures the match (word mode, number of rounds, password, whether to show drawings from other sessions) and starts the game.
4. Players take turns drawing a chosen word while the others type guesses in the chat.
5. Correct guesses earn points (faster = more points); the drawer earns points for each correct guess.
6. If time runs out, the answer is revealed and play moves to the next player.
7. After all rounds, the ranking is shown and the host can start a new game.
8. Finished drawings are saved to the gallery, grouped by session.

## Prerequisites

```bash
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --locked    # must match the wasm-bindgen version in client/Cargo.toml
```

`rust-toolchain.toml` already pins the wasm target.

## Running from the terminal

```bash
./scripts/build-wasm.sh      # build the WASM client into web/pkg
./scripts/build-server.sh    # build the self-contained server executable
./dist/server/server         # (or server.exe on Windows)
```

The server prompts for a port (type `0` to auto-select one) and a player limit (2 to 20). It then prints `http://localhost:<port>/` plus every non-loopback IPv4 address.

## Running from RustRover

Open the project folder; the shared run configurations in `.run/` are available:

- **Build WASM** — compiles `client` to wasm32 and writes `web/pkg/client.js` + `client_bg.wasm`.
- **Run Server (LAN)** — builds WASM first, then runs `cargo run -p server`.
- **Build Server** — type-checks/builds the server only.

## Branches

- `dev` — active development branch.
- `main` — stable branch. Changes land here through pull requests from `dev`.

## Localization

User-facing strings live in `locales/pt-BR.json` and `locales/en.json`. The client and server load them at runtime/build time; the UI language can be switched from the join screen.

## Project layout

```
Cargo.toml               workspace
shared/                  protocol types
server/                  axum host + WebSocket game (assets embedded at build)
client/                  wasm-bindgen client
web/                     HTML/CSS + generated pkg/
locales/                 translation files
scripts/                 build scripts
.github/workflows/       CI build + release automation
```
EOF
echo done