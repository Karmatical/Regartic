//! Authoritative Gartic-style game loop. All state lives in one task that
//! receives player events from the WebSocket handlers and ticks on a timer.

use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use shared::*;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

use crate::storage;

use crate::words::WORDS;

pub enum Event {
    Join {
        id: String,
        name: String,
        avatar: Option<String>,
        client_id: Option<String>,
        password: Option<String>,
        lang: Option<String>,
        tx: UnboundedSender<ServerMessage>,
    },
    Leave {
        id: String,
    },
    Message {
        id: String,
        msg: ClientMessage,
    },
}

const START_COUNTDOWN: u64 = 5;
const CHOOSE_SECS: u64 = 15;
const DRAW_SECS: u64 = 75;
const INTERVAL_SECS: u64 = 6;
const MAX_HISTORY: usize = 20_000;

/// Tiny xorshift generator, enough for picking words and reveal positions.
struct Rng(u64);

impl Rng {
    fn new() -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9e37_79b9_7f4a_7c15);
        Self(nanos | 1)
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            0
        } else {
            (self.next_u64() % n as u64) as usize
        }
    }

    fn shuffle<T>(&mut self, items: &mut [T]) {
        for i in (1..items.len()).rev() {
            let j = self.below(i + 1);
            items.swap(i, j);
        }
    }
}

struct Client {
    name: String,
    lang: String,
    tx: UnboundedSender<ServerMessage>,
}

#[derive(Clone)]
struct Player {
    id: String,
    name: String,
    avatar: Option<String>,
    client_id: Option<String>,
    score: u32,
    guessed: bool,
}

pub struct Game {
    clients: HashMap<String, Client>,
    players: Vec<Player>,
    host: Option<String>,
    auto_word: bool,
    config: shared::RoomConfig,
    matches_played: u32,
    session_name: String,
    max_players: usize,
    bg_color: String,
    bg_tex: u8,
    banned: HashSet<String>,
    avatar_cache: HashMap<String, String>,
    drawings: Vec<shared::Drawing>,
    phase: Phase,
    drawer: Option<String>,
    last_drawer: Option<String>,
    turn: u32,
    total_turns: u32,
    remaining: u32,
    deadline: Option<Instant>,
    phase_started: Instant,
    word: String,
    choices: Vec<String>,
    /// (elapsed fraction at which the letter is revealed, letter index)
    reveal_schedule: Vec<(f32, usize)>,
    history: Vec<DrawOp>,
    rng: Rng,
}

/// Run the game loop forever, consuming events from the WebSocket handlers.
pub async fn run(mut rx: UnboundedReceiver<Event>, max_players: usize) {
    let mut game = Game::new(max_players);
    let mut ticker = tokio::time::interval(Duration::from_millis(200));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    loop {
        tokio::select! {
            maybe = rx.recv() => {
                let Some(ev) = maybe else { break };
                game.handle(ev);
            }
            _ = ticker.tick() => game.on_tick(),
        }
    }
}

impl Game {
    fn new(max_players: usize) -> Self {
        storage::ensure_dir();
        let banned = storage::load_banned();
        storage::ensure_dir();
        let session_name = storage::init_session();
        let config = storage::load_config();
        let auto_word = config.auto_word;
        let drawings = storage::load_drawings();
        let avatar_cache = storage::load_avatars();
        Self {
            clients: HashMap::new(),
            players: Vec::new(),
            host: None,
            auto_word,
            config,
            matches_played: 0,
            session_name,
            max_players: max_players.max(2).min(20),
            bg_color: "#ffffff".to_string(),
            bg_tex: 0,
            banned,
            avatar_cache,
            drawings,
            phase: Phase::Waiting,
            drawer: None,
            last_drawer: None,
            turn: 0,
            total_turns: 0,
            remaining: 0,
            deadline: None,
            phase_started: Instant::now(),
            word: String::new(),
            choices: Vec::new(),
            reveal_schedule: Vec::new(),
            history: Vec::new(),
            rng: Rng::new(),
        }
    }

    // ----- messaging helpers ------------------------------------------------

    fn send_to(&self, id: String, msg: ServerMessage) {
        if let Some(client) = self.clients.get(&id) {
            let _ = client.tx.send(msg);
        }
    }

    fn broadcast(&self, msg: ServerMessage) {
        for client in self.clients.values() {
            let _ = client.tx.send(msg.clone());
        }
    }

    fn broadcast_state(&self) {
        self.broadcast(ServerMessage::State {
            state: self.state(),
        });
    }

    fn log(&self, kind: LogKind, key: &str, args: Vec<String>) {
        self.broadcast(ServerMessage::Log {
            kind,
            key: key.to_string(),
            args,
        });
    }

    fn log_to(&self, id: String, kind: LogKind, key: &str, args: Vec<String>) {
        self.send_to(
            id,
            ServerMessage::Log {
                kind,
                key: key.to_string(),
                args,
            },
        );
    }

    fn name_of(&self, id: String) -> Option<String> {
        self.clients.get(&id).map(|c| c.name.clone())
    }

    // ----- state snapshot ---------------------------------------------------

    fn state(&self) -> GameState {
        let mut players: Vec<shared::Player> = self
            .players
            .iter()
            .map(|p| shared::Player {
                id: p.id.clone(),
                name: p.name.clone(),
                score: p.score,
                guessed: p.guessed,
                avatar: p.avatar.clone(),
            })
            .collect();
        players.sort_by(|a, b| b.score.cmp(&a.score).then(a.id.cmp(&b.id)));

        let hint = match self.phase {
            Phase::Drawing => self.masked_hint(),
            Phase::Interval | Phase::Ended => self.word.clone(),
            _ => String::new(),
        };

        GameState {
            phase: self.phase,
            players,
            drawer: self.drawer.clone(),
            host: self.host.clone(),
            auto_word: self.auto_word,
            match_target: self.config.matches,
            matches_played: self.matches_played,
            has_password: self.config.password.is_some(),
            show_other_sessions: self.config.show_other_sessions,
            custom_words_count: self.config.words.len(),
            bg_color: self.bg_color.clone(),
            bg_tex: self.bg_tex,
            turn: self.turn,
            total_turns: self.total_turns,
            remaining: self.remaining,
            hint,
            letters: self.word.chars().filter(|c| c.is_alphabetic()).count(),
        }
    }

    fn masked_hint(&self) -> String {
        let elapsed = self.phase_started.elapsed().as_secs_f32();
        let frac = (elapsed / DRAW_SECS as f32).clamp(0.0, 1.0);
        let reveals = self
            .reveal_schedule
            .iter()
            .filter(|(at, _)| frac >= *at)
            .count();
        let revealed: HashSet<usize> = self
            .reveal_schedule
            .iter()
            .take(reveals)
            .map(|(_, idx)| *idx)
            .collect();

        let mut parts: Vec<String> = Vec::new();
        let mut letter_idx = 0usize;
        for ch in self.word.chars() {
            if ch.is_alphabetic() {
                if revealed.contains(&letter_idx) {
                    parts.push(ch.to_uppercase().to_string());
                } else {
                    parts.push("_".to_string());
                }
                letter_idx += 1;
            } else if ch == ' ' {
                parts.push(" ".to_string());
            } else {
                parts.push(ch.to_string());
            }
        }
        parts.join(" ")
    }

    fn all_guessers_done(&self) -> bool {
        self.players
            .iter()
            .filter(|p| Some(p.id.clone()) != self.drawer)
            .all(|p| p.guessed)
    }

    // ----- events -----------------------------------------------------------

    fn handle(&mut self, ev: Event) {
        match ev {
            Event::Join { id, name, avatar, client_id, password, lang, tx } => self.on_join(id, name, avatar, client_id, password, lang, tx),
            Event::Leave { id } => self.on_leave(id),
            Event::Message { id, msg } => self.on_message(id, msg),
        }
    }

    fn on_join(&mut self, id: String, raw_name: String, mut avatar: Option<String>, client_id: Option<String>, password: Option<String>, lang: Option<String>, tx: UnboundedSender<ServerMessage>) {
        if self.players.len() >= self.max_players {
            let _ = tx.send(ServerMessage::Log {
                kind: LogKind::Bad,
                key: "server.room_full".to_string(),
                args: Vec::new(),
            });
            return;
        }
        let name = sanitize_name(&raw_name);
        avatar = avatar.filter(|a| a.starts_with("data:image/"));
        let client_id = client_id.filter(|c| !c.trim().is_empty());
        if let Some(cid) = &client_id {
            if self.banned.contains(cid) {
                let _ = tx.send(ServerMessage::Banned);
                return;
            }
            if let Some(a) = &avatar {
                self.avatar_cache.insert(cid.clone(), a.clone());
                storage::save_avatar(cid, a);
            } else if let Some(cached) = self.avatar_cache.get(cid).cloned() {
                avatar = Some(cached);
            }
        }
        // password check
        if let Some(req) = &self.config.password {
            if password.as_deref() != Some(req.as_str()) {
                let _ = tx.send(ServerMessage::WrongPassword);
                return;
            }
        }
        if self.host.is_none() {
            self.host = Some(id.clone());
        }
        let lang = lang.unwrap_or_else(|| "pt-BR".to_string());
        self.clients.insert(
            id.clone(),
            Client {
                name: name.clone(),
                lang,
                tx,
            },
        );
        self.players.push(Player {
            id: id.clone(),
            name: name.clone(),
            avatar: avatar.clone(),
            client_id: client_id.clone(),
            score: 0,
            guessed: false,
        });

        self.send_to(id.clone(), ServerMessage::Welcome { id: id.clone() });
        if matches!(self.phase, Phase::Drawing | Phase::Interval) && !self.history.is_empty() {
            self.send_to(
                id.clone(),
                ServerMessage::History {
                    ops: self.history.clone(),
                },
            );
        }
        let mut all = self.drawings.clone();
        if self.config.show_other_sessions {
            for sess in storage::list_sessions() {
                if sess == self.session_name { continue; }
                all.extend(storage::load_session_drawings(&sess));
            }
        }
        if !all.is_empty() {
            self.send_to(
                id.clone(),
                ServerMessage::Drawings {
                    items: all,
                },
            );
        }

        self.log(LogKind::Info, "server.joined", vec![name.to_string()]);

        if self.phase == Phase::Starting {
            self.total_turns = self.total_turns.max(self.players.len() as u32);
        }
        let users: Vec<(String,String)> = self.players.iter().map(|p| (p.id.clone(), p.name.clone())).collect();
        storage::save_users(&users);
        self.broadcast_state();
    }

    fn on_leave(&mut self, id: String) {
        let Some(client) = self.clients.remove(&id) else {
            return;
        };
        let name = client.name;
        self.players.retain(|p| p.id != id);
        if self.host == Some(id.clone()) {
            self.host = self.players.first().map(|p| p.id.clone());
        }
        self.log(LogKind::Info, "server.left", vec![name.to_string()]);

        match self.phase {
            Phase::Waiting | Phase::Ended => self.broadcast_state(),
            Phase::Starting => {
                if self.players.len() < 2 {
                    self.begin_waiting();
                }
                self.broadcast_state();
            }
            Phase::Choosing | Phase::Drawing | Phase::Interval => {
                if self.players.len() < 2 {
                    self.abort_game();
                } else if self.drawer == Some(id.clone()) {
                    match self.phase {
                        Phase::Choosing => self.begin_choosing(),
                        Phase::Drawing => self.begin_interval(),
                        _ => self.broadcast_state(),
                    }
                } else if self.phase == Phase::Drawing && self.all_guessers_done() {
                    self.begin_interval();
                } else {
                    self.broadcast_state();
                }
            }
        }
    }

    fn on_message(&mut self, id: String, msg: ClientMessage) {
        let Some(name) = self.name_of(id.clone()) else {
            return;
        };

        match msg {
            ClientMessage::Hello { .. } => {}
            ClientMessage::Start => {
                if self.host == Some(id.clone()) && matches!(self.phase, Phase::Waiting | Phase::Ended) && self.players.len() >= 2 {
                    if self.config.matches > 0 && self.matches_played >= self.config.matches {
                        self.log_to(id, LogKind::Bad, "server.session_ended", Vec::new());
                        return;
                    }
                    self.begin_starting(START_COUNTDOWN);
                }
            }
            ClientMessage::ChooseWord { index } => {
                if self.phase == Phase::Choosing && self.drawer == Some(id) {
                    if let Some(word) = self.choices.get(index as usize).cloned() {
                        self.start_drawing(word);
                    }
                }
            }
            ClientMessage::Guess { text } => self.on_guess(id, &name, &text),
            ClientMessage::Chat { text } => {
                if self.drawer == Some(id.clone()) {
                    return;
                }
                let text = text.trim();
                if !text.is_empty() {
                    let text: String = text.chars().take(200).collect();
                    storage::append_chat(&format!("{}: {}", name, text));
                    self.broadcast(ServerMessage::Chat { author: name, text });
                }
            }
            ClientMessage::Draw { op } => {
                if self.phase == Phase::Drawing && self.drawer == Some(id) {
                    if let Some(op) = sanitize_op(&op) {
                        match &op {
                            DrawOp::Clear => self.history.clear(),
                            _ => {
                                if self.history.len() < MAX_HISTORY {
                                    self.history.push(op.clone());
                                }
                            }
                        }
                        self.broadcast(ServerMessage::Draw { op });
                    }
                }
            }
            ClientMessage::Skip => self.on_skip(id, &name),
            ClientMessage::Config { config } => {
                if self.host == Some(id.clone()) {
                    // validate words count
                    let mut cfg = config.clone();
                    if !cfg.words.is_empty() && cfg.words.len() < 3 {
                        // pad not needed; reject by keeping old
                    }
                    if cfg.words.len() > 1024 {
                        cfg.words.truncate(1024);
                    }
                    if !cfg.words.is_empty() && cfg.words.len() < 3 {
                        cfg.words = self.config.words.clone();
                    }
                    // validate password
                    if let Some(pw) = &cfg.password {
                        if pw.len() < 2 || pw.len() > 16 || !pw.chars().all(|c| c.is_ascii_alphanumeric()) {
                            cfg.password = self.config.password.clone();
                        }
                    }
                    if cfg.matches > 1000 { cfg.matches = 0; }
                    self.config = cfg.clone();
                    self.auto_word = cfg.auto_word;
                    storage::save_config(&cfg);
                    // users file
                    let users: Vec<(String,String)> = self.players.iter().map(|p| (p.id.clone(), p.name.clone())).collect();
                    storage::save_users(&users);
                    // reload other sessions drawings if toggle
                    if cfg.show_other_sessions {
                        // merge handled in broadcast drawings? We'll store other drawings in a separate vec? For simplicity, when sending drawings we include current only.
                    }
                    self.broadcast_state();
                }
            }
            ClientMessage::Background { color, texture } => {
                if self.phase == Phase::Drawing && self.drawer == Some(id.clone()) {
                    let valid_color = color.len() == 7
                        && color.starts_with('#')
                        && color[1..].chars().all(|c| c.is_ascii_hexdigit());
                    if valid_color && texture <= 3 {
                        self.bg_color = color;
                        self.bg_tex = texture;
                        self.broadcast_state();
                    }
                }
            }
            ClientMessage::SaveDrawing { turn, png } => {
                // store png in session drawings folder
                let dir = storage::session_dir().join("drawings");
                let _ = std::fs::create_dir_all(&dir);
                let fname = format!("turn_{}_uploaded.png", turn);
                // strip data url prefix
                let b64 = if let Some(comma) = png.find(',') { &png[comma+1..] } else { png.as_str() };
                if let Ok(bytes) = base64_decode(b64) {
                    let _ = std::fs::write(dir.join(fname), bytes);
                }
            }
            ClientMessage::Kick { id: target } => {
                if self.host != Some(id.clone()) || target == id {
                    return;
                }
                if !self.players.iter().any(|p| p.id == target) {
                    return;
                }
                let target_name = self.name_of(target.clone()).unwrap_or_default();
                let target_lang = self.clients.get(&target).map(|c| c.lang.clone()).unwrap_or_else(|| "pt-BR".to_string());
                self.send_to(target.clone(), ServerMessage::Kicked {
                    reason: crate::i18n::t(&target_lang, "server.kicked"),
                });
                // remove player
                self.clients.remove(&target);
                self.players.retain(|p| p.id != target);
                if self.host == Some(target.clone()) {
                    self.host = self.players.first().map(|p| p.id.clone());
                }
                self.log(LogKind::Info, "server.kicked_log", vec![target_name.clone()]);
                // handle phase like leave
                if self.drawer == Some(target.clone()) {
                    match self.phase {
                        Phase::Choosing => self.begin_choosing(),
                        Phase::Drawing => self.begin_interval(),
                        _ => self.broadcast_state(),
                    }
                }
                if self.players.len() < 2 && matches!(self.phase, Phase::Choosing | Phase::Drawing | Phase::Interval | Phase::Starting) {
                    if self.players.len() < 2 {
                        if matches!(self.phase, Phase::Choosing | Phase::Drawing | Phase::Interval) {
                            self.abort_game();
                        } else {
                            self.begin_waiting();
                            self.broadcast_state();
                        }
                    }
                } else {
                    self.broadcast_state();
                }
                self.broadcast_state();
            }
            ClientMessage::Ban { id: target } => {
                if self.host != Some(id.clone()) || target == id {
                    return;
                }
                let target_player = self.players.iter().find(|p| p.id == target).cloned();
                let Some(tp) = target_player else { return; };
                if let Some(cid) = tp.client_id.clone() {
                    self.banned.insert(cid);
                    storage::save_banned(&self.banned);
                }
                let target_name = tp.name.clone();
                self.send_to(target.clone(), ServerMessage::Banned);
                self.clients.remove(&target);
                self.players.retain(|p| p.id != target);
                if self.host == Some(target.clone()) {
                    self.host = self.players.first().map(|p| p.id.clone());
                }
                self.log(LogKind::Info, "server.banned_log", vec![target_name.clone()]);
                if self.drawer == Some(target.clone()) {
                    match self.phase {
                        Phase::Choosing => self.begin_choosing(),
                        Phase::Drawing => self.begin_interval(),
                        _ => {}
                    }
                }
                self.broadcast_state();
            }
        }
    }

    fn on_guess(&mut self, id: String, name: &str, raw: &str) {
        if self.phase != Phase::Drawing || self.drawer == Some(id.clone()) {
            return;
        }
        let text = raw.trim();
        if text.is_empty() {
            return;
        }
        let Some(pos) = self.players.iter().position(|p| p.id == id) else {
            return;
        };
        if self.players[pos].guessed {
            return;
        }

        if normalize(text) == normalize(&self.word) {
            let order = self.players.iter().filter(|p| p.guessed).count();
            let bonus = if order == 0 {
                10
            } else {
                (10u32.saturating_sub(2 * order as u32)).max(4)
            };
            self.players[pos].score += bonus;
            self.players[pos].guessed = true;
            if let Some(drawer_id) = self.drawer.clone() {
                if let Some(dpos) = self.players.iter().position(|p| p.id == drawer_id) {
                    self.players[dpos].score += 5;
                }
            }
            self.log(LogKind::Good, "server.guessed", vec![name.to_string()]);
            if self.all_guessers_done() {
                self.begin_interval();
            } else {
                self.broadcast_state();
            }
        } else {
            let text: String = text.chars().take(200).collect();
            self.broadcast(ServerMessage::Chat {
                author: name.to_string(),
                text,
            });
        }
    }

    fn on_skip(&mut self, id: String, name: &str) {
        if self.drawer != Some(id.clone()) {
            return;
        }
        match self.phase {
            Phase::Choosing => {
                self.choices = self.pick_choices(3);
                self.remaining = CHOOSE_SECS as u32;
                self.deadline = Some(Instant::now() + Duration::from_secs(CHOOSE_SECS));
                self.phase_started = Instant::now();
                self.send_to(
                    id,
                    ServerMessage::Choices {
                        words: self.choices.clone(),
                    },
                );
                self.broadcast_state();
            }
            Phase::Drawing => {
                self.log(LogKind::Bad, "server.skipped", vec![name.to_string()]);
                self.begin_interval();
            }
            _ => {}
        }
    }

    // ----- phase transitions ------------------------------------------------

    fn pick_choices(&mut self, count: usize) -> Vec<String> {
        let pool_owned: Vec<String> = if self.config.words.is_empty() {
            WORDS.iter().map(|w| w.to_string()).collect()
        } else {
            self.config.words.clone()
        };
        let mut pool: Vec<String> = pool_owned;
        // shuffle indices
        let mut idx: Vec<usize> = (0..pool.len()).collect();
        self.rng.shuffle(&mut idx);
        idx.into_iter().take(count).filter_map(|i| pool.get(i).cloned()).collect()
    }

    fn pick_drawer(&mut self) {
        let n = self.players.len();
        let idx = match self
            .last_drawer
            .clone()
            .and_then(|d| self.players.iter().position(|p| p.id == d))
        {
            Some(pos) => (pos + 1) % n,
            None => (self.turn.saturating_sub(1) as usize) % n,
        };
        let id = self.players[idx].id.clone();
        self.drawer = Some(id.clone());
        self.last_drawer = Some(id);
    }

    fn begin_waiting(&mut self) {
        self.phase = Phase::Waiting;
        self.deadline = None;
        self.remaining = 0;
        self.drawer = None;
        self.last_drawer = None;
        self.turn = 0;
        self.total_turns = 0;
        self.word.clear();
        self.choices.clear();
        self.reveal_schedule.clear();
        self.history.clear();
        for p in &mut self.players {
            p.guessed = false;
        }
    }

    fn abort_game(&mut self) {
        self.begin_waiting();
        self.broadcast(ServerMessage::Draw { op: DrawOp::Clear });
        self.log(
            LogKind::Bad,
            "server.game_cancelled",
            Vec::new(),
        );
        self.broadcast_state();
    }

    fn begin_starting(&mut self, secs: u64) {
        self.phase = Phase::Starting;
        self.drawer = None;
        self.last_drawer = None;
        self.turn = 0;
        self.total_turns = if self.config.matches > 0 {
            self.config.matches
        } else {
            u32::MAX
        };
        self.word.clear();
        self.choices.clear();
        self.reveal_schedule.clear();
        self.history.clear();
        self.bg_color = "#ffffff".to_string();
        self.bg_tex = 0;
        for p in &mut self.players {
            p.score = 0;
            p.guessed = false;
        }
        self.remaining = secs as u32;
        self.deadline = Some(Instant::now() + Duration::from_secs(secs));
        self.phase_started = Instant::now();
        self.broadcast(ServerMessage::Draw { op: DrawOp::Clear });
        self.log(LogKind::Info, "server.new_game", Vec::new());
        self.broadcast_state();
    }

    fn start_turn(&mut self) {
        if self.players.len() < 2 {
            self.abort_game();
            return;
        }
        self.turn += 1;
        if self.turn > self.total_turns {
            self.end_game();
            return;
        }
        self.pick_drawer();
        if self.auto_word {
            let word = self.pick_choices(1).into_iter().next().unwrap_or_default();
            if word.is_empty() {
                self.begin_choosing();
            } else {
                self.start_drawing(word);
            }
        } else {
            self.begin_choosing();
        }
    }

    fn begin_choosing(&mut self) {
        self.phase = Phase::Choosing;
        self.remaining = CHOOSE_SECS as u32;
        self.deadline = Some(Instant::now() + Duration::from_secs(CHOOSE_SECS));
        self.phase_started = Instant::now();
        self.word.clear();
        self.reveal_schedule.clear();
        self.history.clear();
        self.bg_color = "#ffffff".to_string();
        self.bg_tex = 0;
        for p in &mut self.players {
            p.guessed = false;
        }
        self.choices = self.pick_choices(3);
        if let Some(drawer) = self.drawer.clone() {
            self.send_to(
                drawer.clone(),
                ServerMessage::Choices {
                    words: self.choices.clone(),
                },
            );
            if let Some(name) = self.name_of(drawer.clone()) {
                self.log(LogKind::Info, "server.turn_of", vec![name.to_string()]);
            }
        }
        self.broadcast(ServerMessage::Draw { op: DrawOp::Clear });
        self.broadcast_state();
    }

    fn start_drawing(&mut self, word: String) {
        self.phase = Phase::Drawing;
        self.choices.clear();
        self.word = word.clone();
        self.history.clear();
        for p in &mut self.players {
            p.guessed = false;
        }
        self.remaining = DRAW_SECS as u32;
        self.deadline = Some(Instant::now() + Duration::from_secs(DRAW_SECS));
        self.phase_started = Instant::now();

        let letters = word.chars().filter(|c| c.is_alphabetic()).count();
        let reveal_count = if letters >= 6 {
            2
        } else if letters >= 4 {
            1
        } else {
            0
        };
        let mut indices: Vec<usize> = (0..letters).collect();
        self.rng.shuffle(&mut indices);
        let fractions = [0.55f32, 0.80f32];
        self.reveal_schedule = indices
            .into_iter()
            .take(reveal_count)
            .enumerate()
            .map(|(i, idx)| (fractions.get(i).copied().unwrap_or(0.85), idx))
            .collect();

        if let Some(drawer) = self.drawer.clone() {
            self.send_to(
                drawer.clone(),
                ServerMessage::Word {
                    word: word.clone(),
                },
            );
            self.log_to(
                drawer.clone(),
                LogKind::Info,
                "server.your_turn_word",
                vec![word.clone()],
            );
        }
        self.broadcast(ServerMessage::Draw { op: DrawOp::Clear });
        self.broadcast_state();
    }

    fn begin_interval(&mut self) {
        if !self.history.is_empty() {
            let drawer_name = self
                .drawer
                .clone()
                .and_then(|id| self.name_of(id))
                .unwrap_or_default();
            let ts = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
            self.drawings.push(shared::Drawing {
                turn: self.turn,
                drawer: drawer_name.clone(),
                word: self.word.clone(),
                ops: self.history.clone(),
                bg_color: self.bg_color.clone(),
                bg_tex: self.bg_tex,
                created_at: ts,
                session: self.session_name.clone(),
            });
            let users: Vec<(String,String)> = self.players.iter().map(|p| (p.id.clone(), p.name.clone())).collect();
            storage::save_users(&users);
            storage::save_drawings(&self.drawings);
            let mut all = self.drawings.clone();
            if self.config.show_other_sessions {
                for sess in storage::list_sessions() {
                    if sess == self.session_name { continue; }
                    all.extend(storage::load_session_drawings(&sess));
                }
            }
            self.broadcast(ServerMessage::Drawings {
                items: all,
            });
        }
        self.phase = Phase::Interval;
        self.remaining = INTERVAL_SECS as u32;
        self.deadline = Some(Instant::now() + Duration::from_secs(INTERVAL_SECS));
        self.phase_started = Instant::now();
        if self.all_guessers_done() {
            self.log(LogKind::Good, "server.all_guessed", Vec::new());
        }
        self.log(LogKind::Info, "server.answer_was", vec![self.word.clone()]);
        self.log(LogKind::Info, "server.interval", Vec::new());
        self.broadcast_state();
    }

    fn end_game(&mut self) {
        self.matches_played += 1;
        // stats
        let mut scores = std::collections::HashMap::new();
        for p in &self.players { scores.insert(p.id.clone(), p.score); }
        let winner = self.state().players.first().map(|p| p.name.clone()).unwrap_or_default();
        let mut stats = storage::load_stats();
        stats.matches.push(storage::MatchResult { turn: self.turn, winner, scores: scores.clone() });
        for (id, sc) in scores { *stats.totals.entry(id).or_insert(0) += sc; }
        storage::save_stats(&stats);
        self.phase = Phase::Ended;
        self.deadline = None;
        self.remaining = 0;
        self.drawer = None;
        self.log(LogKind::Info, "server.game_over", Vec::new());
        let ranking = self.state().players;
        for (i, p) in ranking.iter().enumerate() {
            self.log(
                LogKind::Good,
                "server.ranking",
                vec![(i + 1).to_string(), p.name.clone(), p.score.to_string()],
            );
        }
        self.broadcast_state();
    }

    fn on_tick(&mut self) {
        let Some(deadline) = self.deadline else {
            return;
        };
        let now = Instant::now();
        if now >= deadline {
            match self.phase {
                Phase::Starting => {
                    if self.players.len() >= 2 {
                        self.start_turn();
                    } else {
                        self.begin_waiting();
                        self.broadcast_state();
                    }
                }
                Phase::Choosing => {
                    let word = self.choices.first().cloned().unwrap_or_default();
                    if word.is_empty() {
                        self.start_turn();
                    } else {
                        self.start_drawing(word);
                    }
                }
                Phase::Drawing => self.begin_interval(),
                Phase::Interval => self.start_turn(),
                _ => {}
            }
        } else {
            let ms = deadline.duration_since(now).as_millis() as u64;
            let remaining = ms.div_ceil(1000) as u32;
            if remaining != self.remaining {
                self.remaining = remaining;
                self.broadcast_state();
            }
        }
    }
}

// ----- free helpers ---------------------------------------------------------

fn sanitize_name(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(20)
        .collect();
    if cleaned.trim().is_empty() {
        "Jogador".to_string()
    } else {
        cleaned
    }
}

/// Lowercase, strip accents and punctuation so guesses ignore case/accents.
fn normalize(s: &str) -> String {
    let mut out = String::new();
    let mut prev_space = false;
    for ch in s.trim().chars().flat_map(|c| c.to_lowercase()) {
        let folded = match ch {
            'á' | 'à' | 'â' | 'ã' | 'ä' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'õ' | 'ö' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            other => other,
        };
        if folded.is_alphanumeric() {
            out.push(folded);
            prev_space = false;
        } else if !prev_space && !out.is_empty() {
            out.push(' ');
            prev_space = true;
        }
    }
    out.trim_end().to_string()
}

fn sanitize_op(op: &DrawOp) -> Option<DrawOp> {
    fn point(p: [f32; 2]) -> Option<[f32; 2]> {
        if p[0].is_finite() && p[1].is_finite() {
            Some([p[0].clamp(0.0, 1.0), p[1].clamp(0.0, 1.0)])
        } else {
            None
        }
    }
    fn style(s: &Style) -> Option<Style> {
        if !s.width.is_finite() {
            return None;
        }
        let valid_color = s.color.len() == 7
            && s.color.starts_with('#')
            && s.color[1..].chars().all(|c| c.is_ascii_hexdigit());
        Some(Style {
            color: if valid_color {
                s.color.clone()
            } else {
                "#000000".to_string()
            },
            width: s.width.clamp(1.0, 40.0),
            erase: s.erase,
        })
    }
    match op {
        DrawOp::Clear => Some(DrawOp::Clear),
        DrawOp::Pencil {
            style: s,
            from,
            to,
        } => Some(DrawOp::Pencil {
            style: style(s)?,
            from: point(*from)?,
            to: point(*to)?,
        }),
        DrawOp::Line {
            style: s,
            from,
            to,
        } => Some(DrawOp::Line {
            style: style(s)?,
            from: point(*from)?,
            to: point(*to)?,
        }),
        DrawOp::Rect {
            style: s,
            from,
            to,
        } => Some(DrawOp::Rect {
            style: style(s)?,
            from: point(*from)?,
            to: point(*to)?,
        }),
        DrawOp::Ellipse {
            style: s,
            from,
            to,
        } => Some(DrawOp::Ellipse {
            style: style(s)?,
            from: point(*from)?,
            to: point(*to)?,
        }),
    }
}


fn base64_decode(s: &str) -> Result<Vec<u8>, ()> {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.decode(s).map_err(|_| ())
}
