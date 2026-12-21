//! Wire protocol shared by the server and the wasm client.

use serde::{Deserialize, Serialize};

/// Current stage of the match.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Waiting,
    Starting,
    Choosing,
    Drawing,
    Interval,
    Ended,
}

/// A player as shown in the sidebar list.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Player {
    pub id: String,
    pub name: String,
    pub score: u32,
    pub guessed: bool,
    pub avatar: Option<String>,
}

/// Room configuration controlled by the host.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RoomConfig {
    pub auto_word: bool,
    pub matches: u32,
    pub words: Vec<String>,
    pub password: Option<String>,
    pub show_other_sessions: bool,
}

/// Full match snapshot, broadcast on every meaningful change.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GameState {
    pub phase: Phase,
    pub players: Vec<Player>,
    pub drawer: Option<String>,
    pub host: Option<String>,
    pub turn: u32,
    pub total_turns: u32,
    pub auto_word: bool,
    pub match_target: u32,
    pub matches_played: u32,
    pub has_password: bool,
    pub show_other_sessions: bool,
    pub custom_words_count: usize,
    pub bg_color: String,
    pub bg_tex: u8,
    pub remaining: u32,
    pub hint: String,
    pub letters: usize,
}

/// Paint style attached to each draw operation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Style {
    pub color: String,
    pub width: f32,
    pub erase: bool,
}

/// A drawing operation.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "tool", rename_all = "snake_case")]
pub enum DrawOp {
    Pencil { style: Style, from: [f32; 2], to: [f32; 2] },
    Line { style: Style, from: [f32; 2], to: [f32; 2] },
    Rect { style: Style, from: [f32; 2], to: [f32; 2] },
    Ellipse { style: Style, from: [f32; 2], to: [f32; 2] },
    Clear,
}

/// Colour of a line in the game log.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogKind { Info, Good, Bad }

/// A completed drawing captured at the end of a turn.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Drawing {
    pub turn: u32,
    pub drawer: String,
    pub word: String,
    pub ops: Vec<DrawOp>,
    pub bg_color: String,
    pub bg_tex: u8,
    #[serde(default)]
    pub created_at: u64,
    #[serde(default)]
    pub session: String,
}

/// Messages sent from the browser to the server.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMessage {
    Hello { name: String, avatar: Option<String>, client_id: Option<String>, password: Option<String>, lang: Option<String> },
    Start,
    Config { config: RoomConfig },
    Background { color: String, texture: u8 },
    ChooseWord { index: u8 },
    Guess { text: String },
    Chat { text: String },
    Draw { op: DrawOp },
    Skip,
    Kick { id: String },
    Ban { id: String },
    SaveDrawing { turn: u32, png: String },
}

/// Messages sent from the server to browsers.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMessage {
    Welcome { id: String },
    State { state: GameState },
    Choices { words: Vec<String> },
    Word { word: String },
    Log { kind: LogKind, key: String, args: Vec<String> },
    Chat { author: String, text: String },
    Draw { op: DrawOp },
    History { ops: Vec<DrawOp> },
    Drawings { items: Vec<Drawing> },
    Kicked { reason: String },
    Banned,
    WrongPassword,
}