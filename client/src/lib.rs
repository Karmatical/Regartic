//! Browser client compiled to WebAssembly.
//!
//! HTML/CSS draw the game window; this Rust module handles the WebSocket
//! connection, the game protocol, the drawing board and the DOM updates.

use std::cell::RefCell;

mod i18n;

use shared::*;
use wasm_bindgen::prelude::*;
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{
    CanvasRenderingContext2d, Document, Element, HtmlButtonElement, HtmlCanvasElement,
    HtmlInputElement, HtmlSelectElement, KeyboardEvent, MessageEvent, PointerEvent, WebSocket, Window,
};

const CANVAS_W: f64 = 640.0;
const CANVAS_H: f64 = 400.0;

const RULES_HTML: &str = r#"<h2>Regras do Jogo</h2>
<p>Cada jogador desenha uma palavra por vez. Os outros tentam adivinhar digitando no campo "Jogue aqui...".</p>
<ul>
<li>Quem acerta ganha pontos (quanto mais rápido, mais pontos).</li>
<li>O desenhista ganha pontos por cada acerto.</li>
<li>Se o tempo acabar a resposta é revelada e passa para o próximo jogador.</li>
<li>O jogador com mais pontos ao final vence.</li>
</ul>
<p>Dica: você pode usar as ferramentas à esquerda para desenhar, escolher cores e ajustar o tamanho do traço.</p>"#;

const ABOUT_HTML: &str = r#"<h2>ReGartic LAN</h2>
<p>Versão local do clássico jogo de desenhar e adivinhar, hospedada na sua rede local.</p>
<h3>Sobre</h3>
<p>ReGartic é um jogo multiplayer em tempo real onde um jogador desenha uma palavra e os demais tentam adivinhá-la. Feito em Rust, compilado para WebAssembly no cliente e servido por um host axum na sua LAN.</p>
<h3>Como funciona</h3>
<ul>
<li>O host roda o servidor e compartilha o link da rede.</li>
<li>Cada jogador escolhe um nome de exibição e uma foto de perfil opcional.</li>
<li>Quando há pelo menos 2 jogadores, inicie a partida.</li>
<li>O desenhista escolhe uma palavra e desenha; os outros digitam palpites.</li>
<li>Pontos por acerto e por desenho; ao final, ranking.</li>
</ul>
<h3>Créditos</h3>
<p>Feito com Rust, WebAssembly, axum e HTML/CSS. Sem dependências externas além do toolchain Rust.</p>"#;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tool {
    Pencil,
    Eraser,
    Line,
    Rect,
    Ellipse,
}

#[derive(Clone, Copy)]
struct Drag {
    start: [f32; 2],
    last: [f32; 2],
    tool: Tool,
}

struct State {
    me: Option<String>,
    game: Option<GameState>,
    my_word: Option<String>,
    choices: Vec<String>,
    ops: Vec<DrawOp>,
    ctx: Option<CanvasRenderingContext2d>,
    tool: Tool,
    color: String,
    width: f32,
    drag: Option<Drag>,
    left: bool,
    overlay_html: String,
    players_html: String,
    palette_colors: Vec<String>,
    sound_on: bool,
    joined: bool,
    my_name: String,
    my_avatar: Option<String>,
    my_password: Option<String>,
    drawings: Vec<Drawing>,
    page: String,
    prev_phase: Option<Phase>,
    prev_drawer: Option<String>,
    is_host: bool,
    // avatar editor
    join_avatar_raw: Option<String>,
    join_avatar_img: Option<web_sys::HtmlImageElement>,
    avatar_zoom: f64,
    avatar_rot: f64,
    avatar_pan_x: f64,
    avatar_pan_y: f64,
    avatar_dragging: bool,
    avatar_drag_start: (f64, f64),
    avatar_drag_pan_start: (f64, f64),
    canvas_bg: String,
    canvas_tex: u8,
    banned: bool,
}

impl Default for State {
    fn default() -> Self {
        Self {
            me: None,
            game: None,
            my_word: None,
            choices: Vec::new(),
            ops: Vec::new(),
            ctx: None,
            tool: Tool::Pencil,
            color: "#000000".to_string(),
            width: 6.0,
            drag: None,
            left: false,
            overlay_html: String::new(),
            players_html: String::new(),
            palette_colors: Vec::new(),
            sound_on: true,
            joined: false,
            my_name: String::new(),
            my_avatar: None,
            my_password: None,
            drawings: Vec::new(),
            page: "game".to_string(),
            prev_phase: None,
            prev_drawer: None,
            is_host: false,
            join_avatar_raw: None,
            join_avatar_img: None,
            avatar_zoom: 1.0,
            avatar_rot: 0.0,
            avatar_pan_x: 0.0,
            avatar_pan_y: 0.0,
            avatar_dragging: false,
            avatar_drag_start: (0.0, 0.0),
            avatar_drag_pan_start: (0.0, 0.0),
            canvas_bg: "#ffffff".to_string(),
            canvas_tex: 0,
            banned: false,
        }
    }
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
    static SOCKET: RefCell<Option<WebSocket>> = RefCell::new(None);
}

fn with_state<R, F: FnOnce(&mut State) -> R>(f: F) -> R {
    STATE.with(|s| f(&mut s.borrow_mut()))
}

fn doc() -> Document {
    web_sys::window().unwrap().document().unwrap()
}

fn win() -> Window {
    web_sys::window().unwrap()
}

fn get(id: &str) -> Option<Element> {
    doc().get_element_by_id(id)
}

fn set_text(id: &str, text: &str) {
    if let Some(el) = get(id) {
        el.set_text_content(Some(text));
    }
}

fn send(msg: &ClientMessage) {
    SOCKET.with(|s| {
        if let Some(ws) = s.borrow().as_ref() {
            if let Ok(text) = serde_json::to_string(msg) {
                let _ = ws.send_with_str(&text);
            }
        }
    });
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn client_id() -> String {
    let storage = win().local_storage().ok().flatten();
    if let Some(storage) = &storage {
        if let Ok(Some(id)) = storage.get_item("client_id") {
            if !id.trim().is_empty() {
                return id;
            }
        }
    }
    let id = format!("c{}", uuid_like());
    if let Some(storage) = &storage {
        let _ = storage.set_item("client_id", &id);
    }
    id
}

fn uuid_like() -> String {
    // simple pseudo-uuid using Math.random
    let mut s = String::new();
    for _ in 0..32 {
        let d = (js_sys::Math::random() * 16.0) as u32;
        s.push_str(&format!("{:x}", d));
    }
    s
}

fn player_name() -> String {
    let storage = win().local_storage().ok().flatten();
    if let Some(storage) = &storage {
        if let Ok(Some(name)) = storage.get_item("player_name") {
            if !name.trim().is_empty() {
                return name;
            }
        }
    }
    let name = format!("Player-{:03}", (js_sys::Math::random() * 1000.0) as u32);
    if let Some(storage) = &storage {
        let _ = storage.set_item("player_name", &name);
    }
    name
}

fn play_sound(name: &str) {
    let url = format!("/assets/{}.mp3", name);
    if let Ok(audio) = web_sys::HtmlAudioElement::new_with_src(&url) {
        let _ = audio.set_volume(0.6);
        let _ = audio.play();
    }
}

fn set_status_text(text: &str) {
    set_text("status-text", text);
}

fn set_status_class(class: &str) {
    if let Some(el) = get("status") {
        el.set_class_name(class);
    }
}

fn schedule_reconnect() {
    let cb = Closure::once_into_js(move || connect());
    let _ = win().set_timeout_with_callback_and_timeout_and_arguments_0(cb.unchecked_ref(), 1500);
}

fn connect() {
    let left = with_state(|st| st.left);
    if left {
        return;
    }
    with_state(|st| {
        st.me = None;
        st.game = None;
        st.ops.clear();
        st.overlay_html.clear();
        st.players_html.clear();
    });
    set_status_text(&i18n::t("status.connecting"));
    set_status_class("status offline");

    let loc = win().location();
    let scheme = if loc.protocol().unwrap_or_default() == "https:" {
        "wss"
    } else {
        "ws"
    };
    let host = loc.host().unwrap_or_else(|_| "localhost:3000".to_string());
    let url = format!("{scheme}://{host}/ws");

    let ws = match WebSocket::new(&url) {
        Ok(ws) => ws,
        Err(_) => {
            set_status_text(&i18n::t("status.connection_failed"));
            schedule_reconnect();
            return;
        }
    };

    SOCKET.with(|s| *s.borrow_mut() = Some(ws.clone()));

    // onopen
    {
        let onopen = Closure::<dyn FnMut()>::new(move || {
            if with_state(|st| st.left) {
                return;
            }
            let joined = with_state(|st| st.joined);
            if joined {
                let (name, avatar, password) = with_state(|st| (st.my_name.clone(), st.my_avatar.clone(), st.my_password.clone()));
                let name = if name.trim().is_empty() {
                    player_name()
                } else {
                    name
                };
                let msg = ClientMessage::Hello { name, avatar, client_id: Some(client_id()), password, lang: Some(i18n::get_lang()) };
                if let Ok(text) = serde_json::to_string(&msg) {
                    SOCKET.with(|s| {
                        if let Some(ws) = s.borrow().as_ref() {
                            let _ = ws.send_with_str(&text);
                        }
                    });
                }
            } else {
                show_join_overlay();
            }
            set_status_text(&i18n::t("status.connected"));
            set_status_class("status online");
        });
        ws.set_onopen(Some(onopen.as_ref().unchecked_ref()));
        onopen.forget();
    }

    // onmessage
    {
        let onmessage = Closure::<dyn FnMut(MessageEvent)>::new(move |event: MessageEvent| {
            if with_state(|st| st.left) {
                return;
            }
            let Some(text) = event.data().as_string() else {
                return;
            };
            match serde_json::from_str::<ServerMessage>(&text) {
                Ok(ServerMessage::Welcome { id }) => {
                    with_state(|st| st.me = Some(id));
                    render_all();
                }
                Ok(ServerMessage::State { state }) => {
                    let mut sound: Option<&str> = None;
                    let mut should_switch_config = false;
                    with_state(|st| {
                        let phase_changed = st.prev_phase != Some(state.phase);
                        let drawer_changed = st.prev_drawer != state.drawer;
                        if phase_changed {
                            match state.phase {
                                Phase::Starting => sound = Some("Countdown"),
                                Phase::Choosing | Phase::Drawing => {
                                    if state.drawer.as_ref() == st.me.as_ref() {
                                        sound = Some("YourTurn");
                                    } else {
                                        sound = Some("Turn");
                                    }
                                }
                                Phase::Interval => sound = Some("Timeout"),
                                _ => {}
                            }
                        } else if drawer_changed && matches!(state.phase, Phase::Choosing | Phase::Drawing) {
                            if state.drawer.as_ref() == st.me.as_ref() {
                                sound = Some("YourTurn");
                            } else {
                                sound = Some("Turn");
                            }
                        }
                        let reset = st
                            .game
                            .as_ref()
                            .map(|g| (g.turn, g.phase))
                            != Some((state.turn, state.phase));
                        if reset {
                            st.ops.clear();
                        }
                        st.prev_phase = Some(state.phase);
                        st.prev_drawer = state.drawer.clone();
                        st.game = Some(state.clone());
                        st.canvas_bg = state.bg_color.clone();
                        st.canvas_tex = state.bg_tex;
                        st.is_host = st.me.as_ref() == st.game.as_ref().and_then(|g| g.host.clone()).as_ref();
                        if st
                            .game
                            .as_ref()
                            .map(|g| g.phase != Phase::Choosing)
                            .unwrap_or(true)
                        {
                            st.choices.clear();
                        }
                        if st
                            .game
                            .as_ref()
                            .map(|g| g.phase != Phase::Drawing)
                            .unwrap_or(true)
                        {
                            st.my_word = None;
                        }
                        if st.is_host && matches!(st.game.as_ref().map(|g| g.phase), Some(Phase::Waiting) | Some(Phase::Ended)) {
                            should_switch_config = true;
                        }
                    });
                    if let Some(s) = sound {
                        play_sound(s);
                    }
                    redraw();
                    render_all();
                    if should_switch_config {
                        switch_page("config");
                    } else {
                        // if game running, ensure host not stuck on config
                        let phase_running = with_state(|st| st.game.as_ref().map(|g| !matches!(g.phase, Phase::Waiting | Phase::Ended)).unwrap_or(false));
                        if phase_running {
                            let on_config = with_state(|st| st.page == "config");
                            if on_config {
                                switch_page("game");
                            }
                        }
                    }
                }
                Ok(ServerMessage::Choices { words }) => {
                    with_state(|st| st.choices = words);
                    render_all();
                }
                Ok(ServerMessage::Word { word }) => {
                    with_state(|st| st.my_word = Some(word));
                    render_all();
                }
                Ok(ServerMessage::Log { kind, key, args }) => append_log(&kind, &key, &args),
                Ok(ServerMessage::Chat { author, text }) => append_chat(&author, &text),
                Ok(ServerMessage::Draw { op }) => {
                    if matches!(op, DrawOp::Clear) {
                        with_state(|st| st.ops.clear());
                    } else {
                        with_state(|st| st.ops.push(op.clone()));
                    }
                    redraw();
                }
                Ok(ServerMessage::History { ops }) => {
                    with_state(|st| st.ops = ops);
                    redraw();
                }
                Ok(ServerMessage::Drawings { items }) => {
                    with_state(|st| st.drawings = items);
                    render_drawings();
                }
                Ok(ServerMessage::Kicked { reason }) => {
                    with_state(|st| st.left = true);
                    SOCKET.with(|s| {
                        if let Some(ws) = s.borrow_mut().take() {
                            let _ = ws.close();
                        }
                    });
                    show_modal(&format!("<h2>Expulso</h2><p>{}</p>", esc(&reason)));
                    render_all();
                }
                Ok(ServerMessage::WrongPassword) => {
                    with_state(|st| {
                        st.joined = false;
                        st.left = false;
                    });
                    show_join_overlay();
                    if let Some(el) = get("join-error") {
                        el.set_text_content(Some("Senha incorreta."));
                    }
                    // close socket so the next join attempt re-handshakes cleanly
                    SOCKET.with(|s| {
                        if let Some(ws) = s.borrow().as_ref() {
                            let _ = ws.close();
                        }
                        *s.borrow_mut() = None;
                    });
                }
                Ok(ServerMessage::Banned) => {
                    with_state(|st| {
                        st.banned = true;
                        st.left = true;
                    });
                    SOCKET.with(|s| {
                        if let Some(ws) = s.borrow_mut().take() {
                            let _ = ws.close();
                        }
                    });
                    show_banned_screen();
                }
                Err(err) => {
                    web_sys::console::warn_1(&format!("bad server message: {err}").into());
                }
            }
        });
        ws.set_onmessage(Some(onmessage.as_ref().unchecked_ref()));
        onmessage.forget();
    }

    // onclose
    {
        let onclose = Closure::<dyn FnMut()>::new(move || {
            SOCKET.with(|s| *s.borrow_mut() = None);
            let left = with_state(|st| st.left);
            if left {
                render_all();
                return;
            }
            with_state(|st| {
                st.me = None;
                st.game = None;
                st.ops.clear();
            });
            redraw();
            render_all();
            append_log(&LogKind::Info, "status.reconnecting", &[]);
            schedule_reconnect();
        });
        ws.set_onclose(Some(onclose.as_ref().unchecked_ref()));
        onclose.forget();
    }
}

// ----- rendering -----------------------------------------------------------

fn avatar_color(id: &str) -> &'static str {
    const COLORS: [&str; 8] = [
        "#4a90d9", "#e67e22", "#27ae60", "#9b59b6", "#e74c3c", "#16a085", "#f39c12",
        "#2c3e50",
    ];
    let mut h: usize = 0;
    for b in id.bytes() {
        h = h.wrapping_mul(31).wrapping_add(b as usize);
    }
    COLORS[h % COLORS.len()]
}

fn build_players_html() -> String {
    with_state(|st| {
        let Some(game) = &st.game else {
            return format!("<li class=\"empty\">{}</li>", i18n::t("players.waiting"));
        };
        let me = st.me.clone();
        let phase = game.phase;
        let drawer = game.drawer.clone();
        let host = game.host.clone();
        let mut out = String::new();
        for p in &game.players {
            let is_drawer = Some(p.id.clone()) == drawer;
            let status = if matches!(phase, Phase::Drawing | Phase::Choosing) {
                if is_drawer {
                    if phase == Phase::Choosing {
                        "Escolhendo"
                    } else {
                        "Desenhando"
                    }
                } else if p.guessed {
                    "Acertou!"
                } else {
                    ""
                }
            } else {
                ""
            };
            let cls = if is_drawer {
                "player drawing"
            } else if p.guessed {
                "player guessed"
            } else {
                "player"
            };
            let cls = if Some(p.id.clone()) == me {
                format!("{} me", cls)
            } else {
                cls.to_string()
            };
            let you = if Some(p.id.clone()) == me {
                "<span class=\"you\">você</span>"
            } else {
                ""
            };
            let crown = if host == Some(p.id.clone()) {
                "<svg class=\"crown\" viewBox=\"0 0 24 24\"><path d=\"M3 18l3-10 6 5 6-5 3 10H3z\"/></svg>"
            } else {
                ""
            };
            let avatar_html = if let Some(av) = &p.avatar {
                format!("<img class=\"avatar-img\" src=\"{}\" alt=\"\" />", esc(av))
            } else {
                let color = avatar_color(&p.id);
                let initial: String = p
                    .name
                    .chars()
                    .next()
                    .map(|c| c.to_uppercase().collect())
                    .unwrap_or_else(|| "?".to_string());
                format!("<span class=\"avatar\" style=\"background:{}\">{}</span>", color, esc(&initial))
            };
            out.push_str(&format!(
                "<li class=\"{cls}\" data-player-id=\"{pid}\">{avatar}<div class=\"pinfo\"><div class=\"pname\">{name}{you}{crown}</div><div class=\"pscore\">{score} pontos</div></div><span class=\"pstatus\">{status}</span></li>",
                cls = cls,
                avatar = avatar_html,
                name = esc(&p.name),
                pid = esc(&p.id),
                score = p.score,
                status = esc(status),
            ));
        }
        out
    })
}

fn build_overlay_html() -> String {
    with_state(|st| {
        if st.left {
            return format!(
                "<div class=\"bubble\"><div class=\"bubble-title\">{}</div><div class=\"bubble-sub\">{}</div><button class=\"word-choice\" data-action=\"voltar\">{}</button></div>",
                i18n::t("overlay.left.title"), i18n::t("overlay.left.sub"), i18n::t("overlay.left.button")
            );
        }
        let Some(game) = &st.game else {
            return format!(
                "<div class=\"bubble\"><div class=\"bubble-sub\">{}</div><div class=\"bubble-title\">{}</div><div class=\"bubble-sub\">{}</div></div>",
                i18n::t("overlay.waiting.room"), i18n::t("overlay.waiting.title"), i18n::t("overlay.waiting.sub")
            );
        };
        let is_drawer = game.drawer == st.me && game.drawer.is_some();
        match game.phase {
            Phase::Waiting => {
                if game.players.len() >= 2 {
                    format!(
                        "<div class=\"bubble\"><div class=\"bubble-sub\">{}</div><div class=\"bubble-title\">{}</div><div class=\"bubble-sub\">{}</div></div>",
                        i18n::t("overlay.waiting.room"), i18n::t("overlay.waiting_config.title"), i18n::t("overlay.waiting_config.sub")
                    )
                } else {
                    format!(
                        "<div class=\"bubble\"><div class=\"bubble-sub\">{}</div><div class=\"bubble-title\">{}</div><div class=\"bubble-sub\">{}</div></div>",
                        i18n::t("overlay.waiting.room"), i18n::t("overlay.waiting.title"), i18n::t("overlay.waiting.sub")
                    )
                }
            },
            Phase::Starting => format!(
                "<div class=\"bubble\"><div class=\"bubble-sub\">{}</div><div class=\"bubble-title\">{}</div></div>",
                i18n::t("overlay.starting.sub"), i18n::fmt("overlay.starting.title", &[&game.remaining.to_string()])
            ),
            Phase::Choosing => {
                if is_drawer {
                    let mut b = format!(
                        "<div class=\"bubble\"><div class=\"bubble-title\">{}</div><div class=\"word-choices\">",
                        i18n::t("overlay.choosing.drawer.title")
                    );
                    for (i, w) in st.choices.iter().enumerate() {
                        b.push_str(&format!(
                            "<button class=\"word-choice\" data-choice=\"{i}\">{w}</button>",
                            i = i,
                            w = esc(w)
                        ));
                    }
                    b.push_str("</div></div>");
                    b
                } else {
                    let drawer_name = game
                        .players
                        .iter()
                        .find(|p| Some(p.id.clone()) == game.drawer)
                        .map(|p| p.name.clone())
                        .unwrap_or_default();
                    format!(
                        "<div class=\"bubble\"><div class=\"bubble-sub\">{}</div><div class=\"bubble-title\">{}</div><div class=\"bubble-sub\">{}</div></div>",
                        i18n::t("overlay.choosing.other.sub"), esc(&drawer_name), i18n::t("overlay.choosing.other.suffix")
                    )
                }
            }
            Phase::Drawing => String::new(),
            Phase::Interval => format!(
                "<div class=\"bubble\"><div class=\"bubble-title\">{}</div><div class=\"bubble-sub\">{}</div></div>",
                i18n::t("overlay.interval.title"), i18n::fmt("overlay.interval.sub", &[&esc(&game.hint)])
            ),
            Phase::Ended => {
                let mut b = format!(
                    "<div class=\"bubble bubble-ended\"><div class=\"bubble-title\">{}</div><ol class=\"ranking\">",
                    i18n::t("overlay.ended.title")
                );
                for (i, p) in game.players.iter().enumerate() {
                    b.push_str(&format!(
                        "<li><span class=\"rk-pos\">{}º</span><span class=\"rk-name\">{}</span><span class=\"rk-score\">{} pts</span></li>",
                        i + 1,
                        esc(&p.name),
                        p.score
                    ));
                }
                b.push_str(&format!(
                    "</ol><button class=\"word-choice\" data-action=\"again\">{}</button></div>",
                    i18n::t("overlay.ended.play_again")
                ));
                b
            }
        }
    })
}

fn render_all() {
    // players
    let html = build_players_html();
    let mut changed = false;
    with_state(|st| {
        if st.players_html != html {
            st.players_html = html.clone();
            changed = true;
        }
    });
    if changed {
        if let Some(el) = get("players") {
            el.set_inner_html(&html);
        }
    }

    // overlay
    let overlay = build_overlay_html();
    let mut changed = false;
    with_state(|st| {
        if st.overlay_html != overlay {
            st.overlay_html = overlay.clone();
            changed = true;
        }
    });
    if changed {
        if let Some(el) = get("overlay") {
            el.set_inner_html(&overlay);
        }
    }

    // nav config visibility for host
    if let Some(el) = get("nav-config") {
        if let Ok(e) = el.dyn_into::<web_sys::HtmlElement>() {
            let _ = e.style().set_property("display", if with_state(|st| st.is_host) { "inline-block" } else { "none" });
        }
    }
    // enable config start button only for host with enough players
    let (host, enough, waiting) = with_state(|st| {
        let enough = st.game.as_ref().map(|g| g.players.len() >= 2).unwrap_or(false);
        let waiting = st
            .game
            .as_ref()
            .map(|g| matches!(g.phase, Phase::Waiting | Phase::Ended))
            .unwrap_or(true);
        (st.is_host, enough, waiting)
    });
    set_button_disabled("btn-start-match", !(host && enough && waiting));
    update_sidebar();
    update_guess_input();
    update_tools_visibility();
    update_themes_visibility();
    apply_canvas_background();
    update_chat_input();
    update_sound_button();
}

fn update_sidebar() {
    with_state(|st| {
        let Some(game) = &st.game else {
            set_text("round-text", &i18n::t("round.waiting"));
            set_timer(0.0);
            set_text("hint-text", "DICA: —");
            set_button_visible("btn-start", true);
            set_button_disabled("btn-start", true);
            set_button_text("btn-start", "Iniciar jogo");
            set_button_visible("btn-pular", false);
            return;
        };
        let round_text = match game.phase {
            Phase::Waiting => i18n::t("round.waiting_players"),
            Phase::Starting => i18n::t("round.new_game"),
            Phase::Choosing | Phase::Drawing | Phase::Interval => {
                if game.match_target == 0 {
                    format!("Rodada {}", game.turn)
                } else {
                    format!("Rodada {}/{}", game.turn, game.total_turns)
                }
            }
            Phase::Ended => "Fim de jogo".to_string(),
        };
        set_text("round-text", &round_text);

        let denom: u32 = match game.phase {
            Phase::Choosing => 15,
            Phase::Drawing => 75,
            Phase::Interval => 6,
            Phase::Starting => 5,
            _ => 1,
        };
        let pct = if denom > 0 {
            game.remaining as f32 / denom as f32 * 100.0
        } else {
            0.0
        };
        set_timer(pct);

        let hint = if game.phase == Phase::Drawing {
            if st.me == game.drawer {
                i18n::fmt("hint.word", &[&st.my_word.clone().unwrap_or_default()])
            } else {
                i18n::fmt("hint.letters", &[&game.letters.to_string(), &game.hint])
            }
        } else if matches!(game.phase, Phase::Interval | Phase::Ended) {
            i18n::fmt("hint.answer", &[&game.hint])
        } else {
            i18n::t("hint.none")
        };
        set_text("hint-text", &hint);

        let show_start = matches!(game.phase, Phase::Waiting | Phase::Ended);
        set_button_visible("btn-start", show_start);
        if show_start {
            set_button_disabled("btn-start", game.players.len() < 2);
            let label = if game.phase == Phase::Ended {
                "Jogar novamente"
            } else {
                "Iniciar jogo"
            };
            set_button_text("btn-start", label);
        }
        let show_skip = st.me == game.drawer && matches!(game.phase, Phase::Choosing | Phase::Drawing);
        set_button_visible("btn-pular", show_skip);
    });
}

fn update_guess_input() {
    let (disabled, placeholder) = with_state(|st| {
        let Some(game) = &st.game else {
            return (true, i18n::t("input.guess.wait"));
        };
        let me = st.me.clone();
        let is_drawer = me == game.drawer;
        let already = game
            .players
            .iter()
            .find(|p| Some(p.id.clone()) == me)
            .map(|p| p.guessed)
            .unwrap_or(false);
        let enabled = game.phase == Phase::Drawing && !is_drawer && !already;
        let placeholder = if enabled {
i18n::t("input.guess.play")
        } else {
            match game.phase {
                Phase::Choosing => {
                    if is_drawer {
                        i18n::t("input.guess.choose")
                    } else {
                        i18n::t("input.guess.wait")
                    }
                }
                Phase::Interval => i18n::t("input.guess.interval"),
                Phase::Starting => i18n::t("input.guess.starting"),
                Phase::Ended => i18n::t("round.game_over"),
                _ => i18n::t("input.guess.wait"),
            }
        };
        (!enabled, placeholder)
    });
    if let Some(el) = get("guess-input") {
        if let Ok(inp) = el.dyn_into::<HtmlInputElement>() {
            inp.set_disabled(disabled);
            inp.set_placeholder(&placeholder);
        }
    }
}

fn update_tools_visibility() {
    let show = with_state(|st| {
        st.me.is_some()
            && st
                .game
                .as_ref()
                .map(|g| g.phase == Phase::Drawing && g.drawer == st.me)
                .unwrap_or(false)
    });
    if let Some(el) = get("tools-col") {
        if show {
            let _ = el.class_list().add_1("show");
        } else {
            let _ = el.class_list().remove_1("show");
        }
    }
}

fn update_themes_visibility() {
    let show = with_state(|st| {
        st.me.is_some()
            && st
                .game
                .as_ref()
                .map(|g| g.phase == Phase::Drawing && g.drawer == st.me)
                .unwrap_or(false)
    });
    if let Some(el) = get("themes") {
        if let Ok(e) = el.dyn_into::<web_sys::HtmlElement>() {
            let _ = e.style().set_property("display", if show { "block" } else { "none" });
        }
    }
}

fn apply_canvas_background() {
    let (bg, tex) = with_state(|st| (st.canvas_bg.clone(), st.canvas_tex));
    if let Some(board) = get("board") {
        if let Ok(e) = board.clone().dyn_into::<web_sys::HtmlElement>() {
            let _ = e.style().set_property("background-color", &bg);
        }
        for j in 0..4 {
            let _ = board.class_list().remove_1(&format!("tex-{}", j));
        }
        let _ = board.class_list().add_1(&format!("tex-{}", tex));
    }
}

fn update_chat_input() {
    let disabled = with_state(|st| {
        let Some(game) = &st.game else { return false; };
        st.me.is_some() && game.drawer == st.me
    });
    if let Some(el) = get("chat-input") {
        if let Ok(inp) = el.dyn_into::<HtmlInputElement>() {
            inp.set_disabled(disabled);
            if disabled {
                inp.set_placeholder(&i18n::t("input.chat.drawer"));
            } else {
                inp.set_placeholder(&i18n::t("input.chat.default"));
            }
        }
    }
}

fn update_sound_button() {
    let on = with_state(|st| st.sound_on);
    if let Some(el) = get("btn-sound") {
        let svg = if on {
            "<svg viewBox='0 0 24 24' width='16' height='16' fill='none' stroke='currentColor' stroke-width='2'><path d='M3 9v6h4l5 5V4L7 9H3z'/><path d='M16 8a5 5 0 0 1 0 8'/></svg>"
        } else {
            "<svg viewBox='0 0 24 24' width='16' height='16' fill='none' stroke='currentColor' stroke-width='2'><path d='M3 9v6h4l5 5V4L7 9H3z'/><line x1='18' y1='8' x2='22' y2='12'/><line x1='22' y1='8' x2='18' y2='12'/></svg>"
        };
        el.set_inner_html(svg);
    }
}

fn set_timer(pct: f32) {
    if let Some(el) = get("timer-fill") {
        if let Ok(e) = el.dyn_into::<web_sys::HtmlElement>() {
            let _ = e.style().set_property("width", &format!("{pct}%"));
        }
    }
}

fn set_button_visible(id: &str, visible: bool) {
    if let Some(el) = get(id) {
        if let Ok(e) = el.dyn_into::<web_sys::HtmlElement>() {
            let _ = e
                .style()
                .set_property("display", if visible { "block" } else { "none" });
        }
    }
}

fn set_button_disabled(id: &str, disabled: bool) {
    if let Some(el) = get(id) {
        if let Ok(btn) = el.dyn_into::<HtmlButtonElement>() {
            btn.set_disabled(disabled);
        }
    }
}

fn set_button_text(id: &str, text: &str) {
    if let Some(el) = get(id) {
        el.set_text_content(Some(text));
    }
}

fn append_log(kind: &LogKind, key: &str, args: &[String]) {
    let text = i18n::fmt(key, &args.iter().map(|s| s.as_str()).collect::<Vec<_>>());
    if text.contains("entrou") || key == "server.joined" {
        play_sound("Enter");
    }
    if text.contains("saiu") || key == "server.left" {
        play_sound("Left");
    }
    if let Some(container) = get("log") {
        let cls = match kind {
            LogKind::Good => "log-good",
            LogKind::Bad => "log-bad",
            _ => "log-info",
        };
        let line = format!("<div class=\"log-line {cls}\">{}</div>", esc(&text));
        let _ = container.insert_adjacent_html("beforeend", &line);
        scroll_bottom(&container);
        while container.child_element_count() > 200 {
            if let Some(first) = container.first_element_child() {
                let _ = first.remove();
            }
        }
    }
}

fn append_chat(author: &str, text: &str) {
    if let Some(container) = get("chat") {
        let line = format!(
            "<div class=\"chat-line\"><span class=\"chat-author\">{}</span> {}</div>",
            esc(author),
            esc(text)
        );
        let _ = container.insert_adjacent_html("beforeend", &line);
        scroll_bottom(&container);
        while container.child_element_count() > 200 {
            if let Some(first) = container.first_element_child() {
                let _ = first.remove();
            }
        }
    }
}

fn scroll_bottom(el: &Element) {
    el.set_scroll_top(el.scroll_height());
}

// ----- drawing -----------------------------------------------------------

fn draw_op(ctx: &CanvasRenderingContext2d, op: &DrawOp) {
    match op {
        DrawOp::Clear => {
            let _ = ctx.clear_rect(0.0, 0.0, CANVAS_W, CANVAS_H);
        }
        DrawOp::Pencil { style, from, to }
        | DrawOp::Line { style, from, to } => {
            let color = if style.erase {
                "#ffffff".to_string()
            } else {
                style.color.clone()
            };
            ctx.set_stroke_style_str(&color);
            ctx.set_line_width(style.width as f64);
            ctx.set_line_cap("round");
            ctx.set_line_join("round");
            ctx.begin_path();
            ctx.move_to(from[0] as f64 * CANVAS_W, from[1] as f64 * CANVAS_H);
            ctx.line_to(to[0] as f64 * CANVAS_W, to[1] as f64 * CANVAS_H);
            ctx.stroke();
        }
        DrawOp::Rect { style, from, to } => {
            let color = if style.erase {
                "#ffffff".to_string()
            } else {
                style.color.clone()
            };
            ctx.set_stroke_style_str(&color);
            ctx.set_line_width(style.width as f64);
            let x = from[0].min(to[0]) as f64 * CANVAS_W;
            let y = from[1].min(to[1]) as f64 * CANVAS_H;
            let w = (to[0] - from[0]).abs() as f64 * CANVAS_W;
            let h = (to[1] - from[1]).abs() as f64 * CANVAS_H;
            ctx.stroke_rect(x, y, w, h);
        }
        DrawOp::Ellipse { style, from, to } => {
            let color = if style.erase {
                "#ffffff".to_string()
            } else {
                style.color.clone()
            };
            ctx.set_stroke_style_str(&color);
            ctx.set_line_width(style.width as f64);
            let cx = ((from[0] + to[0]) / 2.0) as f64 * CANVAS_W;
            let cy = ((from[1] + to[1]) / 2.0) as f64 * CANVAS_H;
            let rx = ((to[0] - from[0]).abs() / 2.0) as f64 * CANVAS_W;
            let ry = ((to[1] - from[1]).abs() / 2.0) as f64 * CANVAS_H;
            ctx.begin_path();
            let _ = ctx.ellipse(
                cx,
                cy,
                rx.max(0.5),
                ry.max(0.5),
                0.0,
                0.0,
                std::f64::consts::TAU,
            );
            ctx.stroke();
        }
    }
}

fn redraw() {
    STATE.with(|s| {
        let st = s.borrow();
        let Some(ctx) = &st.ctx else {
            return;
        };
        let _ = ctx.clear_rect(0.0, 0.0, CANVAS_W, CANVAS_H);
        for op in &st.ops {
            draw_op(ctx, op);
        }
        if let Some(drag) = &st.drag {
            if let Some(op) = preview_op(&*st, drag) {
                draw_op(ctx, &op);
            }
        }
    });
}

fn preview_op(st: &State, drag: &Drag) -> Option<DrawOp> {
    let style = Style {
        color: st.color.clone(),
        width: st.width,
        erase: false,
    };
    let from = drag.start;
    let to = drag.last;
    match drag.tool {
        Tool::Line => Some(DrawOp::Line { style, from, to }),
        Tool::Rect => Some(DrawOp::Rect { style, from, to }),
        Tool::Ellipse => Some(DrawOp::Ellipse { style, from, to }),
        _ => None,
    }
}

fn canvas_pos(e: &PointerEvent) -> Option<[f32; 2]> {
    let canvas = get("board")?.dyn_into::<HtmlCanvasElement>().ok()?;
    let rect = canvas.get_bounding_client_rect();
    if rect.width() <= 0.0 || rect.height() <= 0.0 {
        return None;
    }
    let x = ((e.client_x() as f64 - rect.left()) / rect.width()).clamp(0.0, 1.0) as f32;
    let y = ((e.client_y() as f64 - rect.top()) / rect.height()).clamp(0.0, 1.0) as f32;
    Some([x, y])
}

fn can_draw() -> bool {
    with_state(|st| {
        st.me.is_some()
            && st
                .game
                .as_ref()
                .map(|g| g.phase == Phase::Drawing && g.drawer == st.me)
                .unwrap_or(false)
    })
}

fn is_drawer() -> bool {
    with_state(|st| {
        st.me.is_some()
            && st
                .game
                .as_ref()
                .map(|g| g.drawer == st.me)
                .unwrap_or(false)
    })
}

fn on_pointer_down(e: PointerEvent) {
    if e.button() != 0 {
        return;
    }
    if !can_draw() {
        return;
    }
    let Some(pos) = canvas_pos(&e) else {
        return;
    };
    let tool = with_state(|st| st.tool);
    let erase = tool == Tool::Eraser;
    with_state(|st| {
        st.drag = Some(Drag {
            start: pos,
            last: pos,
            tool,
        });
    });
    if tool == Tool::Pencil || tool == Tool::Eraser {
        let style = with_state(|st| Style {
            color: st.color.clone(),
            width: st.width,
            erase,
        });
        send(&ClientMessage::Draw {
            op: DrawOp::Pencil {
                style,
                from: pos,
                to: pos,
            },
        });
    }
    if let Some(target) = e.target() {
        if let Ok(el) = target.dyn_into::<Element>() {
            let _ = el.set_pointer_capture(e.pointer_id());
        }
    }
}

fn on_pointer_move(e: PointerEvent) {
    let drag_tool = with_state(|st| st.drag.map(|d| d.tool));
    let Some(tool) = drag_tool else {
        return;
    };
    let Some(pos) = canvas_pos(&e) else {
        return;
    };
    if tool == Tool::Pencil || tool == Tool::Eraser {
        let last = with_state(|st| st.drag.unwrap().last);
        if last != pos {
            let erase = tool == Tool::Eraser;
            let style = with_state(|st| Style {
                color: st.color.clone(),
                width: st.width,
                erase,
            });
            send(&ClientMessage::Draw {
                op: DrawOp::Pencil {
                    style,
                    from: last,
                    to: pos,
                },
            });
            with_state(|st| {
                if let Some(d) = &mut st.drag {
                    d.last = pos;
                }
            });
        }
    } else {
        with_state(|st| {
            if let Some(d) = &mut st.drag {
                d.last = pos;
            }
        });
        redraw();
    }
}

fn on_pointer_up(e: PointerEvent) {
    let drag = with_state(|st| st.drag.take());
    let Some(drag) = drag else {
        return;
    };
    if drag.tool == Tool::Line || drag.tool == Tool::Rect || drag.tool == Tool::Ellipse {
        if drag.start != drag.last {
            let style = with_state(|st| Style {
                color: st.color.clone(),
                width: st.width,
                erase: false,
            });
            let op = match drag.tool {
                Tool::Line => DrawOp::Line {
                    style,
                    from: drag.start,
                    to: drag.last,
                },
                Tool::Rect => DrawOp::Rect {
                    style,
                    from: drag.start,
                    to: drag.last,
                },
                Tool::Ellipse => DrawOp::Ellipse {
                    style,
                    from: drag.start,
                    to: drag.last,
                },
                _ => return,
            };
            send(&ClientMessage::Draw { op });
        }
    }
    redraw();
    if let Some(target) = e.target() {
        if let Ok(el) = target.dyn_into::<Element>() {
            let _ = el.release_pointer_capture(e.pointer_id());
        }
    }
}

// ----- setup -------------------------------------------------------------

fn setup_palette() {
    let colors = [
        "#000000", "#7f7f7f", "#ffffff", "#ed1c24", "#ff7f27", "#fff200", "#22b14c", "#00a2e8",
        "#3f48cc", "#a349a4", "#b97a57", "#ffaec9", "#ffc90e", "#efe4b0", "#b5e61d", "#99d9ea",
        "#7092be", "#c8bfe7", "#ff0000", "#00ff00", "#0000ff",
    ];
    with_state(|st| st.palette_colors = colors.iter().map(|s| s.to_string()).collect());
    if let Some(container) = get("color-palette") {
        for c in colors {
            let btn = doc().create_element("button").unwrap();
            btn.set_class_name("swatch");
            let _ = btn.set_attribute("data-color", c);
            let _ = btn.set_attribute("style", &format!("background:{c}"));
            let color = c.to_string();
            let cb = Closure::<dyn FnMut(web_sys::Event)>::new(move |_e| {
                with_state(|st| st.color = color.clone());
                if with_state(|st| st.tool == Tool::Eraser) {
                    with_state(|st| st.tool = Tool::Pencil);
                }
                refresh_tool_classes();
                refresh_palette_selection();
            });
            let _ = btn.add_event_listener_with_callback("click", cb.as_ref().unchecked_ref());
            cb.forget();
            let _ = container.append_child(&btn);
        }
    }
}

fn setup_tools() {
    let tools = [
        ("tool-pencil", Tool::Pencil),
        ("tool-eraser", Tool::Eraser),
        ("tool-line", Tool::Line),
        ("tool-rect", Tool::Rect),
        ("tool-ellipse", Tool::Ellipse),
    ];
    for (id, tool) in tools {
        if let Some(btn) = get(id) {
            let cb = Closure::<dyn FnMut(web_sys::Event)>::new(move |_e| {
                with_state(|st| st.tool = tool);
                refresh_tool_classes();
            });
            let _ = btn.add_event_listener_with_callback("click", cb.as_ref().unchecked_ref());
            cb.forget();
        }
    }
    if let Some(btn) = get("tool-clear") {
        let cb = Closure::<dyn FnMut(web_sys::Event)>::new(move |_e| {
            if can_draw() {
                send(&ClientMessage::Draw { op: DrawOp::Clear });
            }
        });
        let _ = btn.add_event_listener_with_callback("click", cb.as_ref().unchecked_ref());
        cb.forget();
    }
}

fn setup_size_slider() {
    if let Some(el) = get("size-slider") {
        let cb = Closure::<dyn FnMut(web_sys::Event)>::new(move |_e| {
            if let Some(el) = get("size-slider") {
                if let Ok(inp) = el.dyn_into::<HtmlInputElement>() {
                    let v: f32 = inp.value().parse().unwrap_or(6.0);
                    with_state(|st| st.width = v);
                }
            }
        });
        let _ = el.add_event_listener_with_callback("input", cb.as_ref().unchecked_ref());
        cb.forget();
    }
}

fn setup_theme_swatches() {
    let colors = [
        ("#ffffff", "Branco"),
        ("#2f3b45", "Escuro"),
        ("#b9d0e2", "Azul"),
        ("#8fd14f", "Verde"),
        ("#f0a04b", "Laranja"),
        ("#f29ac0", "Rosa"),
        ("#b9b9b9", "Cinza"),
    ];
    if let Some(container) = get("theme-colors") {
        for (hex, _name) in colors {
            let btn = doc().create_element("button").unwrap();
            btn.set_class_name("swatch small");
            let _ = btn.set_attribute("style", &format!("background:{hex}"));
            let h = hex.to_string();
            let cb = Closure::<dyn FnMut(web_sys::Event)>::new(move |_e| {
                if !is_drawer() { return; }
                with_state(|st| st.canvas_bg = h.clone());
                if let Some(board) = get("board") {
                    if let Ok(e) = board.dyn_into::<web_sys::HtmlElement>() {
                        let _ = e.style().set_property("background-color", &h);
                    }
                }
                let tex = with_state(|st| st.canvas_tex);
                send(&ClientMessage::Background { color: h.clone(), texture: tex as u8 });
                redraw();
            });
            let _ = btn.add_event_listener_with_callback("click", cb.as_ref().unchecked_ref());
            cb.forget();
            let _ = container.append_child(&btn);
        }
        // color wheel
        if let Ok(input) = doc().create_element("input") {
            let _ = input.set_attribute("type", "color");
            let _ = input.set_attribute("value", "#2f3b45");
            let _ = input.set_attribute("title", "Escolher cor");
            let _ = input.set_class_name("swatch color-wheel");
            let cb = Closure::<dyn FnMut(web_sys::Event)>::new(move |_e| {
                if !is_drawer() { return; }
                let h = get("theme-colors")
                    .and_then(|c| c.query_selector("input[type=color]").ok().flatten())
                    .and_then(|e| e.dyn_into::<HtmlInputElement>().ok())
                    .map(|i| i.value())
                    .unwrap_or_default();
                if h.is_empty() { return; }
                with_state(|st| st.canvas_bg = h.clone());
                if let Some(board) = get("board") {
                    if let Ok(e) = board.dyn_into::<web_sys::HtmlElement>() {
                        let _ = e.style().set_property("background-color", &h);
                    }
                }
                let tex = with_state(|st| st.canvas_tex);
                send(&ClientMessage::Background { color: h.clone(), texture: tex as u8 });
                redraw();
            });
            let _ = input.add_event_listener_with_callback("input", cb.as_ref().unchecked_ref());
            let _ = input.add_event_listener_with_callback("change", cb.as_ref().unchecked_ref());
            cb.forget();
            let _ = container.append_child(&input);
        }
    }
    let textures = ["dots", "stripes", "grid", "checks"];
    let patterns = [
        ("var(--pat-dots)", "8px 8px"),
        ("var(--pat-stripes)", "12px 12px"),
        ("var(--pat-grid)", "12px 12px"),
        ("var(--pat-checks)", "12px 12px"),
    ];
    if let Some(container) = get("theme-textures") {
        for (i, _name) in textures.iter().enumerate() {
            let btn = doc().create_element("button").unwrap();
            btn.set_class_name("tex-swatch");
            btn.set_text_content(Some(""));
            let (pat, size) = patterns[i];
            let _ = btn.set_attribute("style", &format!("background-image:{};background-size:{};", pat, size));
            let cls = format!("tex-{}", i);
            let tex_index = i;
            let cb = Closure::<dyn FnMut(web_sys::Event)>::new(move |_e| {
                if !is_drawer() { return; }
                with_state(|st| st.canvas_tex = tex_index as u8);
                if let Some(board) = get("board") {
                    // remove old tex classes
                    for j in 0..4 {
                        let _ = board.class_list().remove_1(&format!("tex-{}", j));
                    }
                    let _ = board.class_list().add_1(&cls);
                }
                let color = with_state(|st| st.canvas_bg.clone());
                send(&ClientMessage::Background { color, texture: tex_index as u8 });
            });
            let _ = btn.add_event_listener_with_callback("click", cb.as_ref().unchecked_ref());
            cb.forget();
            let _ = container.append_child(&btn);
        }
    }
}

fn setup_inputs() {
    if let Some(el) = get("guess-input") {
        let cb = Closure::<dyn FnMut(KeyboardEvent)>::new(move |e: KeyboardEvent| {
            if e.key() == "Enter" {
                e.prevent_default();
                let val = get("guess-input")
                    .and_then(|el| el.dyn_into::<HtmlInputElement>().ok())
                    .map(|i| i.value())
                    .unwrap_or_default();
                let val = val.trim().to_string();
                if !val.is_empty() {
                    send(&ClientMessage::Guess { text: val.clone() });
                }
                if let Some(inp) = get("guess-input")
                    .and_then(|el| el.dyn_into::<HtmlInputElement>().ok())
                {
                    inp.set_value("");
                }
            }
        });
        let _ = el.add_event_listener_with_callback("keydown", cb.as_ref().unchecked_ref());
        cb.forget();
    }
    if let Some(el) = get("chat-input") {
        let cb = Closure::<dyn FnMut(KeyboardEvent)>::new(move |e: KeyboardEvent| {
            if e.key() == "Enter" {
                e.prevent_default();
                let val = get("chat-input")
                    .and_then(|el| el.dyn_into::<HtmlInputElement>().ok())
                    .map(|i| i.value())
                    .unwrap_or_default();
                let val = val.trim().to_string();
                if !val.is_empty() {
                    send(&ClientMessage::Chat { text: val.clone() });
                }
                if let Some(inp) = get("chat-input")
                    .and_then(|el| el.dyn_into::<HtmlInputElement>().ok())
                {
                    inp.set_value("");
                }
            }
        });
        let _ = el.add_event_listener_with_callback("keydown", cb.as_ref().unchecked_ref());
        cb.forget();
    }
}

fn setup_overlay_delegation() {
    if let Some(overlay) = get("overlay") {
        let cb = Closure::<dyn FnMut(web_sys::Event)>::new(move |e: web_sys::Event| {
            if let Some(target) = e.target() {
                if let Ok(el) = target.dyn_into::<Element>() {
                    if let Ok(Some(choice)) = el.closest("[data-choice]") {
                        if let Some(idx) = choice.get_attribute("data-choice").and_then(|v| v.parse::<u8>().ok())
                        {
                            send(&ClientMessage::ChooseWord { index: idx });
                        }
                        return;
                    }
                    if let Ok(Some(action)) = el.closest("[data-action]") {
                        match action.get_attribute("data-action").as_deref() {
                            Some("again") | Some("start") => send(&ClientMessage::Start),
                            Some("voltar") => {
                                let _ = win().location().reload();
                            }
                            _ => {}
                        }
                    }
                }
            }
        });
        let _ = overlay.add_event_listener_with_callback("click", cb.as_ref().unchecked_ref());
        cb.forget();
    }
}

fn setup_canvas_events() {
    if let Some(canvas) = get("board") {
        let cb = Closure::<dyn FnMut(PointerEvent)>::new(on_pointer_down);
        let _ = canvas.add_event_listener_with_callback("pointerdown", cb.as_ref().unchecked_ref());
        cb.forget();

        let cb = Closure::<dyn FnMut(PointerEvent)>::new(on_pointer_move);
        let _ = win().add_event_listener_with_callback("pointermove", cb.as_ref().unchecked_ref());
        cb.forget();

        let cb = Closure::<dyn FnMut(PointerEvent)>::new(on_pointer_up);
        let _ = win().add_event_listener_with_callback("pointerup", cb.as_ref().unchecked_ref());
        cb.forget();

        let cb = Closure::<dyn FnMut(PointerEvent)>::new(|e| {
            if with_state(|st| st.drag.is_some()) {
                on_pointer_up(e);
            }
        });
        let _ = win().add_event_listener_with_callback("pointercancel", cb.as_ref().unchecked_ref());
        cb.forget();
    }
}

fn setup_buttons() {
    if let Some(btn) = get("btn-leave") {
        let cb = Closure::<dyn FnMut(web_sys::Event)>::new(move |_e| {
            with_state(|st| st.left = true);
            SOCKET.with(|s| {
                if let Some(ws) = s.borrow_mut().take() {
                    let _ = ws.close();
                }
            });
            render_all();
        });
        let _ = btn.add_event_listener_with_callback("click", cb.as_ref().unchecked_ref());
        cb.forget();
    }
    if let Some(btn) = get("btn-start") {
        let cb = Closure::<dyn FnMut(web_sys::Event)>::new(move |_e| {
            send(&ClientMessage::Start);
        });
        let _ = btn.add_event_listener_with_callback("click", cb.as_ref().unchecked_ref());
        cb.forget();
    }
    if let Some(btn) = get("btn-pular") {
        let cb = Closure::<dyn FnMut(web_sys::Event)>::new(move |_e| {
            send(&ClientMessage::Skip);
        });
        let _ = btn.add_event_listener_with_callback("click", cb.as_ref().unchecked_ref());
        cb.forget();
    }
    if let Some(btn) = get("btn-sound") {
        let cb = Closure::<dyn FnMut(web_sys::Event)>::new(move |_e| {
            with_state(|st| st.sound_on = !st.sound_on);
            update_sound_button();
        });
        let _ = btn.add_event_listener_with_callback("click", cb.as_ref().unchecked_ref());
        cb.forget();
    }
    if let Some(btn) = get("btn-refresh") {
        let cb = Closure::<dyn FnMut(web_sys::Event)>::new(move |_e| {
            let _ = win().location().reload();
        });
        let _ = btn.add_event_listener_with_callback("click", cb.as_ref().unchecked_ref());
        cb.forget();
    }
    let modal_map = [
        ("btn-rules", RULES_HTML),
        ("btn-info", ABOUT_HTML),
    ];
    for (id, html) in modal_map {
        if let Some(btn) = get(id) {
            let html = html.to_string();
            let cb = Closure::<dyn FnMut(web_sys::Event)>::new(move |_e| {
                show_modal(&html);
            });
            let _ = btn.add_event_listener_with_callback("click", cb.as_ref().unchecked_ref());
            cb.forget();
        }
    }
    if let Some(btn) = get("modal-close") {
        let cb = Closure::<dyn FnMut(web_sys::Event)>::new(move |_e| hide_modal());
        let _ = btn.add_event_listener_with_callback("click", cb.as_ref().unchecked_ref());
        cb.forget();
    }
    if let Some(modal) = get("modal") {
        let cb = Closure::<dyn FnMut(web_sys::Event)>::new(move |e: web_sys::Event| {
            if e.target() == e.current_target() {
                hide_modal();
                return;
            }
            if let Some(target) = e.target() {
                if let Ok(el) = target.dyn_into::<Element>() {
                    if let Ok(Some(btn)) = el.closest("[data-action]") {
                        let action = btn.get_attribute("data-action").unwrap_or_default();
                        let pid = btn.get_attribute("data-player-id").unwrap_or_default();
                        match action.as_str() {
                            "kick" => {
                                if !pid.is_empty() {
                                    send(&ClientMessage::Kick { id: pid });
                                    hide_modal();
                                }
                            }
                            "ban" => {
                                if !pid.is_empty() {
                                    send(&ClientMessage::Ban { id: pid });
                                    hide_modal();
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
        });
        let _ = modal.add_event_listener_with_callback("click", cb.as_ref().unchecked_ref());
        cb.forget();
    }
}

fn switch_page(page: &str) {
    with_state(|st| st.page = page.to_string());
    for p in ["game", "drawings", "about", "config"] {
        if let Some(el) = get(&format!("page-{}", p)) {
            if let Ok(e) = el.dyn_into::<web_sys::HtmlElement>() {
                let _ = e.style().set_property("display", if p == page { "block" } else { "none" });
            }
        }
    }
    let links = doc().query_selector_all(".topnav a").unwrap();
    for i in 0..links.length() {
        if let Some(node) = links.item(i) {
            if let Ok(el) = node.dyn_into::<Element>() {
                let is_active = el.get_attribute("data-page").as_deref() == Some(page);
                el.set_class_name(if is_active { "active" } else { "" });
            }
        }
    }
    if page == "drawings" {
        render_drawings();
    }
    if page == "about" {
        if let Some(el) = get("about-body") {
            el.set_inner_html(ABOUT_HTML);
        }
    }
    if page == "config" {
        let (auto, matches, has_pw, show_other, words_count) = with_state(|st| {
            if let Some(g) = &st.game {
                (g.auto_word, g.match_target, g.has_password, g.show_other_sessions, g.custom_words_count)
            } else {
                (false, 0u32, false, false, 0usize)
            }
        });
        if let Some(sel) = get("config-mode") {
            if let Ok(s) = sel.dyn_into::<web_sys::HtmlSelectElement>() {
                s.set_value(if auto { "auto" } else { "manual" });
            }
        }
        if let Some(inp) = get("config-matches").and_then(|e| e.dyn_into::<HtmlInputElement>().ok()) {
            inp.set_value(&matches.to_string());
        }
        if let Some(inp) = get("config-show-other").and_then(|e| e.dyn_into::<HtmlInputElement>().ok()) {
            inp.set_checked(show_other);
        }
    }
}

fn render_drawings() {
    let html = with_state(|st| {
        if st.drawings.is_empty() {
            return format!("<p class=\"empty\">{}</p>", i18n::t("drawings.empty"));
        }
        // Group drawings by session so each session becomes its own category.
        let mut groups: Vec<(String, Vec<(usize, &Drawing)>)> = Vec::new();
        for (i, d) in st.drawings.iter().enumerate() {
            let sess = if d.session.trim().is_empty() {
                "Esta sessão".to_string()
            } else {
                d.session.clone()
            };
            if let Some(g) = groups.iter_mut().find(|(s, _)| s == &sess) {
                g.1.push((i, d));
            } else {
                groups.push((sess, vec![(i, d)]));
            }
        }
        let mut out = String::new();
        for (sess, items) in &groups {
            out.push_str(&format!(
                "<div class=\"drawing-category\"><h3 class=\"drawing-category-title\">{}</h3><div class=\"drawings-grid\">",
                esc(sess)
            ));
            for (i, d) in items {
                out.push_str(&format!(
                    "<div class=\"drawing-card\" data-idx=\"{}\" style=\"cursor:pointer;\"><canvas class=\"drawing-thumb\" data-idx=\"{}\" width=\"640\" height=\"400\" style=\"width:100%;height:auto;\"></canvas><div class=\"drawing-meta\">{}</div><div style=\"margin-top:6px;\"><button class=\"btn-small\" data-action=\"download-drawing\" data-idx=\"{}\">{}</button></div></div>",
                    i, i, i18n::fmt("drawings.meta", &[&d.turn.to_string(), &esc(&d.drawer), &esc(&d.word)]), i, i18n::t("drawings.download")
                ));
            }
            out.push_str("</div></div>");
        }
        out
    });
    if let Some(container) = get("drawings-grid") {
        container.set_inner_html(&html);
    }
    // draw thumbnails
    with_state(|st| {
        for (i, d) in st.drawings.iter().enumerate() {
            let selector = format!("canvas[data-idx='{}']", i);
            if let Ok(Some(canvas)) = doc().query_selector(&selector) {
                if let Ok(c) = canvas.dyn_into::<HtmlCanvasElement>() {
                    if let Ok(Some(ctxv)) = c.get_context("2d") {
                        if let Ok(ctx) = ctxv.dyn_into::<CanvasRenderingContext2d>() {
                            let _ = ctx.clear_rect(0.0, 0.0, 640.0, 400.0);
                            ctx.set_fill_style_str(&d.bg_color);
                            ctx.fill_rect(0.0, 0.0, 640.0, 400.0);
                            let scale = 1.0;
                            ctx.save();
                            ctx.scale(scale, scale).ok();
                            for op in &d.ops {
                                draw_op(&ctx, op);
                            }
                            ctx.restore();
                        }
                    }
                }
            }
        }
    });
}

fn download_drawing(idx: usize) {
    // render drawing to temp canvas and download
    let (bg, ops) = with_state(|st| {
        if idx >= st.drawings.len() { return ("#ffffff".to_string(), Vec::new()); }
        let d = &st.drawings[idx];
        (d.bg_color.clone(), d.ops.clone())
    });
    let canvas = match doc().create_element("canvas").ok().and_then(|e| e.dyn_into::<HtmlCanvasElement>().ok()) {
        Some(c) => c,
        None => return,
    };
    canvas.set_width(640);
    canvas.set_height(400);
    let ctx = match canvas.get_context("2d").ok().flatten().and_then(|v| v.dyn_into::<CanvasRenderingContext2d>().ok()) {
        Some(c) => c,
        None => return,
    };
    let _ = ctx.clear_rect(0.0, 0.0, 640.0, 400.0);
    ctx.set_fill_style_str(&bg);
    ctx.fill_rect(0.0, 0.0, 640.0, 400.0);
    for op in &ops {
        draw_op(&ctx, op);
    }
    if let Ok(url) = canvas.to_data_url_with_type("image/png") {
        if let Ok(a) = doc().create_element("a").and_then(|e| e.dyn_into::<web_sys::HtmlAnchorElement>().map_err(|_| JsValue::NULL)) {
            let _ = a.set_attribute("href", &url);
            let _ = a.set_attribute("download", &format!("drawing_{}.png", idx));
            a.click();
        }
    }
}

fn show_drawing_viewer(idx: usize) {
    let (turn, drawer, word, ops) = with_state(|st| {
        if idx >= st.drawings.len() {
            return (0, String::new(), String::new(), Vec::new());
        }
        let d = &st.drawings[idx];
        (d.turn, d.drawer.clone(), d.word.clone(), d.ops.clone())
    });
    let html = format!(
        "<h2>Desenho — Rodada {}</h2><p><strong>Por:</strong> {}</p><p><strong>Palavra:</strong> {}</p><canvas id=\"viewer-canvas\" width=\"640\" height=\"400\" style=\"width:100%;height:auto;border:1px solid #ccc;border-radius:4px;\"></canvas>",
        turn, esc(&drawer), esc(&word)
    );
    show_modal(&html);
    // draw
    if let Some(canvas) = get("viewer-canvas").and_then(|e| e.dyn_into::<HtmlCanvasElement>().ok()) {
        if let Ok(Some(ctxv)) = canvas.get_context("2d") {
            if let Ok(ctx) = ctxv.dyn_into::<CanvasRenderingContext2d>() {
                let _ = ctx.clear_rect(0.0, 0.0, CANVAS_W, CANVAS_H);
                let bg = with_state(|st| st.drawings.get(idx).map(|d| d.bg_color.clone()).unwrap_or_else(|| "#ffffff".to_string()));
                ctx.set_fill_style_str(&bg);
                ctx.fill_rect(0.0, 0.0, CANVAS_W, CANVAS_H);
                for op in &ops {
                    draw_op(&ctx, op);
                }
            }
        }
    }
}

fn show_modal(html: &str) {
    if let Some(body) = get("modal-body") {
        body.set_inner_html(html);
    }
    if let Some(m) = get("modal") {
        if let Ok(e) = m.dyn_into::<web_sys::HtmlElement>() {
            let _ = e.style().set_property("display", "flex");
        }
    }
}

fn hide_modal() {
    if let Some(m) = get("modal") {
        if let Ok(e) = m.dyn_into::<web_sys::HtmlElement>() {
            let _ = e.style().set_property("display", "none");
        }
    }
}

fn refresh_tool_classes() {
    let tool = with_state(|st| st.tool);
    let pairs = [
        ("tool-pencil", Tool::Pencil),
        ("tool-eraser", Tool::Eraser),
        ("tool-line", Tool::Line),
        ("tool-rect", Tool::Rect),
        ("tool-ellipse", Tool::Ellipse),
    ];
    for (id, t) in pairs {
        if let Some(el) = get(id) {
            el.set_class_name(if tool == t { "tool-btn active" } else { "tool-btn" });
        }
    }
}

fn refresh_palette_selection() {
    let color = with_state(|st| st.color.clone());
    if let Some(container) = get("color-palette") {
        let children = container.children();
        for i in 0..children.length() {
            if let Some(child) = children.item(i) {
                let c = child.get_attribute("data-color").unwrap_or_default();
                child.set_class_name(if c.eq_ignore_ascii_case(&color) {
                    "swatch selected"
                } else {
                    "swatch"
                });
            }
        }
    }
}

fn setup_nav() {
    let links = doc().query_selector_all(".topnav a").unwrap();
    for i in 0..links.length() {
        if let Some(node) = links.item(i) {
            if let Ok(el) = node.dyn_into::<Element>() {
                let page = el.get_attribute("data-page").unwrap_or_else(|| "game".to_string());
                let cb = Closure::<dyn FnMut(web_sys::Event)>::new(move |e: web_sys::Event| {
                    e.prevent_default();
                    switch_page(&page);
                });
                let _ = el.add_event_listener_with_callback("click", cb.as_ref().unchecked_ref());
                cb.forget();
            }
        }
    }
}

fn setup_lang() {
    if let Some(sel) = get("lang-select").and_then(|e| e.dyn_into::<web_sys::HtmlSelectElement>().ok()) {
        sel.set_value(&i18n::get_lang());
        let cb = Closure::<dyn FnMut(web_sys::Event)>::new(move |_e| {
            if let Some(sel) = get("lang-select").and_then(|e| e.dyn_into::<web_sys::HtmlSelectElement>().ok()) {
                let lang = sel.value();
                i18n::set_lang(&lang);
                if let Some(storage) = win().local_storage().ok().flatten() {
                    let _ = storage.set_item("lang", &lang);
                }
                render_all();
            }
        });
        let _ = sel.add_event_listener_with_callback("change", cb.as_ref().unchecked_ref());
        cb.forget();
    }
}

fn gather_config() -> RoomConfig {
    let auto = get("config-mode").and_then(|e| e.dyn_into::<HtmlSelectElement>().ok()).map(|s| s.value() == "auto").unwrap_or(false);
    let matches: u32 = get("config-matches").and_then(|e| e.dyn_into::<HtmlInputElement>().ok()).and_then(|i| i.value().parse().ok()).unwrap_or(0);
    let pw_raw = get("config-password").and_then(|e| e.dyn_into::<HtmlInputElement>().ok()).map(|i| i.value()).unwrap_or_default();
    let password = if pw_raw.trim().is_empty() { None } else { Some(pw_raw.trim().to_string()) };
    let show_other = get("config-show-other").and_then(|e| e.dyn_into::<HtmlInputElement>().ok()).map(|i| i.checked()).unwrap_or(false);
    let words_raw = get("config-words").and_then(|e| e.dyn_into::<web_sys::HtmlTextAreaElement>().ok()).map(|t| t.value()).unwrap_or_default();
    // need HtmlTextAreaElement feature; fallback via Element? We'll read via get inner? Use input? We'll handle below.
    let words: Vec<String> = words_raw.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect();
    RoomConfig { auto_word: auto, matches, words, password, show_other_sessions: show_other }
}

fn setup_config() {
    if let Some(sel) = get("config-mode") {
        let cb = Closure::<dyn FnMut(web_sys::Event)>::new(move |_e| {});
        let _ = sel.add_event_listener_with_callback("change", cb.as_ref().unchecked_ref());
        cb.forget();
    }
    if let Some(btn) = get("btn-save-config") {
        let cb = Closure::<dyn FnMut(web_sys::Event)>::new(move |_e| {
            send(&ClientMessage::Config { config: gather_config() });
        });
        let _ = btn.add_event_listener_with_callback("click", cb.as_ref().unchecked_ref());
        cb.forget();
    }
    if let Some(btn) = get("btn-start-match") {
        let cb = Closure::<dyn FnMut(web_sys::Event)>::new(move |_e| {
            send(&ClientMessage::Start);
        });
        let _ = btn.add_event_listener_with_callback("click", cb.as_ref().unchecked_ref());
        cb.forget();
    }
}

fn setup_drawings_delegation() {
    if let Some(grid) = get("drawings-grid") {
        let cb = Closure::<dyn FnMut(web_sys::Event)>::new(move |e: web_sys::Event| {
            if let Some(target) = e.target() {
                if let Ok(el) = target.dyn_into::<Element>() {
                    if let Ok(Some(btn)) = el.closest("[data-action='download-drawing']") {
                        if let Some(idx) = btn.get_attribute("data-idx").and_then(|v| v.parse::<usize>().ok()) {
                            download_drawing(idx);
                        }
                        return;
                    }
                    if let Ok(Some(card)) = el.closest(".drawing-card") {
                        if let Some(idx) = card.get_attribute("data-idx").and_then(|v| v.parse::<usize>().ok()) {
                            show_drawing_viewer(idx);
                        }
                    }
                }
            }
        });
        let _ = grid.add_event_listener_with_callback("click", cb.as_ref().unchecked_ref());
        cb.forget();
    }
}

fn setup_players_delegation() {
    if let Some(list) = get("players") {
        let cb = Closure::<dyn FnMut(web_sys::Event)>::new(move |e: web_sys::Event| {
            if let Some(target) = e.target() {
                if let Ok(el) = target.dyn_into::<Element>() {
                    if let Ok(Some(li)) = el.closest("li.player") {
                        if let Some(id) = li.get_attribute("data-player-id") {
                            show_player_profile(&id);
                        }
                    }
                }
            }
        });
        let _ = list.add_event_listener_with_callback("click", cb.as_ref().unchecked_ref());
        cb.forget();
    }
}

fn show_player_profile(id: &str) {
    let html = with_state(|st| {
        let Some(game) = &st.game else { return String::new(); };
        let Some(p) = game.players.iter().find(|p| p.id == id) else { return String::new(); };
        let avatar_html = if let Some(av) = &p.avatar {
            format!("<img class=\"profile-avatar\" src=\"{}\" alt=\"\" />", esc(av))
        } else {
            let color = avatar_color(&p.id);
            let initial: String = p
                .name
                .chars()
                .next()
                .map(|c| c.to_uppercase().collect())
                .unwrap_or_else(|| "?".to_string());
            format!("<div class=\"profile-avatar\" style=\"background:{}\">{}</div>", color, esc(&initial))
        };
        let host_badge = if game.host.as_ref() == Some(&p.id) { i18n::t("profile.host") } else { String::new() };
        let drawer_badge = if game.drawer.as_ref() == Some(&p.id) { i18n::t("profile.drawing") } else { String::new() };
        let you = if st.me.as_ref() == Some(&p.id) { i18n::t("profile.you") } else { String::new() };
        let is_host = st.is_host;
        let is_self = st.me.as_ref() == Some(&p.id);
        let actions = if is_host && !is_self {
            format!(
                "<div class=\"profile-links\">\
                  <button class=\"profile-link danger\" data-action=\"kick\" data-player-id=\"{pid}\">{}</button>\
                  <button class=\"profile-link danger\" data-action=\"ban\" data-player-id=\"{pid}\">{}</button>\
                </div>",
                i18n::t("profile.kick"),
                i18n::t("profile.ban"),
                pid = esc(&p.id)
            )
        } else {
            String::new()
        };
        format!(
            "<h2>{}</h2>\
            <div class=\"profile-card\">\
              <div class=\"profile-head\">{avatar}<div>\
                <div class=\"profile-name\">{name}{you}</div>\
                <div class=\"profile-sub\">{}{host}{drawer}</div>\
                <div class=\"profile-uuid\">{uuid}</div>\
              </div></div>\
              {actions}\
            </div>",
            i18n::fmt("profile.title", &[&esc(&p.name)]),
            i18n::fmt("profile.score", &[&p.score.to_string()]),
            name = esc(&p.name),
            avatar = avatar_html,
            host = host_badge,
            drawer = drawer_badge,
            uuid = esc(&p.id),
            you = you,
            actions = actions,
        )
    });
    if !html.is_empty() {
        show_modal(&html);
    }
}

fn show_banned_screen() {
    // hide join overlay if visible
    hide_join_overlay();
    if let Some(el) = get("banned-overlay") {
        if let Ok(e) = el.dyn_into::<web_sys::HtmlElement>() {
            let _ = e.style().set_property("display", "flex");
        }
    }
}

fn show_join_overlay() {
    if let Some(el) = get("join-overlay") {
        if let Ok(e) = el.dyn_into::<web_sys::HtmlElement>() {
            let _ = e.style().set_property("display", "flex");
        }
    }
}

fn hide_join_overlay() {
    if let Some(el) = get("join-overlay") {
        if let Ok(e) = el.dyn_into::<web_sys::HtmlElement>() {
            let _ = e.style().set_property("display", "none");
        }
    }
}

fn draw_avatar_editor() {
    let img = with_state(|st| st.join_avatar_img.clone());
    let Some(img) = img else { return; };
    if img.natural_width() == 0 { return; }
    let Some(canvas) = get("avatar-canvas").and_then(|e| e.dyn_into::<HtmlCanvasElement>().ok()) else { return; };
    let Some(ctx) = canvas.get_context("2d").ok().flatten().and_then(|v| v.dyn_into::<CanvasRenderingContext2d>().ok()) else { return; };
    let w = canvas.width() as f64;
    let h = canvas.height() as f64;
    let (zoom, rot, px, py) = with_state(|st| (st.avatar_zoom, st.avatar_rot, st.avatar_pan_x, st.avatar_pan_y));
    let _ = ctx.clear_rect(0.0, 0.0, w, h);
    ctx.set_fill_style_str("#eeeeee");
    ctx.fill_rect(0.0, 0.0, w, h);
    ctx.save();
    let _ = ctx.translate(w / 2.0 + px, h / 2.0 + py);
    let _ = ctx.rotate(rot.to_radians());
    let _ = ctx.scale(zoom, zoom);
    let iw = img.natural_width() as f64;
    let ih = img.natural_height() as f64;
    let base = (w / iw).max(h / ih);
    let dw = iw * base;
    let dh = ih * base;
    let _ = ctx.draw_image_with_html_image_element_and_dw_and_dh(&img, -dw / 2.0, -dh / 2.0, dw, dh);
    ctx.restore();
}

fn generate_avatar_data_url(size: u32) -> Option<String> {
    let img = with_state(|st| st.join_avatar_img.clone())?;
    if img.natural_width() == 0 { return None; }
    let canvas = doc().create_element("canvas").ok()?.dyn_into::<HtmlCanvasElement>().ok()?;
    canvas.set_width(size);
    canvas.set_height(size);
    let ctx = canvas.get_context("2d").ok().flatten()?.dyn_into::<CanvasRenderingContext2d>().ok()?;
    let w = size as f64;
    let h = size as f64;
    let (zoom, rot, px, py) = with_state(|st| (st.avatar_zoom, st.avatar_rot, st.avatar_pan_x, st.avatar_pan_y));
    let _ = ctx.clear_rect(0.0, 0.0, w, h);
    ctx.set_fill_style_str("#ffffff");
    ctx.fill_rect(0.0, 0.0, w, h);
    ctx.save();
    let sx = w / 200.0;
    let sy = h / 200.0;
    let _ = ctx.translate(w / 2.0 + px * sx, h / 2.0 + py * sy);
    let _ = ctx.rotate(rot.to_radians());
    let _ = ctx.scale(zoom, zoom);
    let iw = img.natural_width() as f64;
    let ih = img.natural_height() as f64;
    let base = (w / iw).max(h / ih);
    let dw = iw * base;
    let dh = ih * base;
    let _ = ctx.draw_image_with_html_image_element_and_dw_and_dh(&img, -dw / 2.0, -dh / 2.0, dw, dh);
    ctx.restore();
    canvas.to_data_url_with_type("image/jpeg").ok()
}

fn setup_join() {
    // default name
    if let Some(inp) = get("join-name").and_then(|e| e.dyn_into::<HtmlInputElement>().ok()) {
        inp.set_value(&player_name());
    }
    // file input
    if let Some(input) = get("join-avatar") {
        let cb = Closure::<dyn FnMut(web_sys::Event)>::new(move |_e| {
            if let Some(inp) = get("join-avatar").and_then(|e| e.dyn_into::<HtmlInputElement>().ok()) {
                if let Some(files) = inp.files() {
                    if files.length() > 0 {
                        if let Some(file) = files.get(0) {
                            // 10MB limit
                            if file.size() > 10.0 * 1024.0 * 1024.0 {
                                if let Some(err) = get("join-error") {
                                    err.set_text_content(Some("Arquivo muito grande (max 10MB)."));
                                }
                                return;
                            }
                            let is_gif = file.type_() == "image/gif";
                            let reader = web_sys::FileReader::new().unwrap();
                            let reader_clone = reader.clone();
                            let onload = Closure::<dyn FnMut()>::new(move || {
                                if let Ok(res) = reader_clone.result() {
                                    if let Some(s) = res.as_string() {
                                        let src = s.clone();
                                        let img = web_sys::HtmlImageElement::new().unwrap();
                                        let img_clone = img.clone();
                                        let onload_img = Closure::<dyn FnMut()>::new(move || {
                                            with_state(|st| st.join_avatar_img = Some(img_clone.clone()));
                                            with_state(|st| {
                                                st.join_avatar_raw = Some(s.clone());
                                                st.avatar_zoom = 1.0;
                                                st.avatar_rot = 0.0;
                                                st.avatar_pan_x = 0.0;
                                                st.avatar_pan_y = 0.0;
                                            });
                                            draw_avatar_editor();
                                        });
                                        img.set_onload(Some(onload_img.as_ref().unchecked_ref()));
                                        onload_img.forget();
                                        img.set_src(&src);
                                    }
                                }
                            });
                            reader.set_onload(Some(onload.as_ref().unchecked_ref()));
                            onload.forget();
                            let _ = reader.read_as_data_url(&file);
                        }
                    }
                }
            }
        });
        let _ = input.add_event_listener_with_callback("change", cb.as_ref().unchecked_ref());
        cb.forget();
    }
    // zoom/rotate controls
    if let Some(el) = get("avatar-zoom") {
        let cb = Closure::<dyn FnMut(web_sys::Event)>::new(move |_e| {
            if let Some(inp) = get("avatar-zoom").and_then(|e| e.dyn_into::<HtmlInputElement>().ok()) {
                let v: f64 = inp.value().parse().unwrap_or(1.0);
                with_state(|st| st.avatar_zoom = v);
                draw_avatar_editor();
            }
        });
        let _ = el.add_event_listener_with_callback("input", cb.as_ref().unchecked_ref());
        cb.forget();
    }
    if let Some(el) = get("avatar-rotate") {
        let cb = Closure::<dyn FnMut(web_sys::Event)>::new(move |_e| {
            if let Some(inp) = get("avatar-rotate").and_then(|e| e.dyn_into::<HtmlInputElement>().ok()) {
                let v: f64 = inp.value().parse().unwrap_or(0.0);
                with_state(|st| st.avatar_rot = v);
                draw_avatar_editor();
            }
        });
        let _ = el.add_event_listener_with_callback("input", cb.as_ref().unchecked_ref());
        cb.forget();
    }
    // pan on canvas
    if let Some(canvas) = get("avatar-canvas") {
        let cb = Closure::<dyn FnMut(PointerEvent)>::new(move |e: PointerEvent| {
            with_state(|st| {
                st.avatar_dragging = true;
                st.avatar_drag_start = (e.client_x() as f64, e.client_y() as f64);
                st.avatar_drag_pan_start = (st.avatar_pan_x, st.avatar_pan_y);
            });
        });
        let _ = canvas.add_event_listener_with_callback("pointerdown", cb.as_ref().unchecked_ref());
        cb.forget();

        let cb = Closure::<dyn FnMut(PointerEvent)>::new(move |e: PointerEvent| {
            let dragging = with_state(|st| st.avatar_dragging);
            if !dragging { return; }
            let (sx, sy) = with_state(|st| st.avatar_drag_start);
            let (px0, py0) = with_state(|st| st.avatar_drag_pan_start);
            let dx = e.client_x() as f64 - sx;
            let dy = e.client_y() as f64 - sy;
            with_state(|st| {
                st.avatar_pan_x = px0 + dx;
                st.avatar_pan_y = py0 + dy;
            });
            draw_avatar_editor();
        });
        let _ = win().add_event_listener_with_callback("pointermove", cb.as_ref().unchecked_ref());
        cb.forget();

        let cb = Closure::<dyn FnMut(PointerEvent)>::new(move |_e: PointerEvent| {
            with_state(|st| st.avatar_dragging = false);
        });
        let _ = win().add_event_listener_with_callback("pointerup", cb.as_ref().unchecked_ref());
        cb.forget();
    }
    // submit
    if let Some(btn) = get("join-submit") {
        let cb = Closure::<dyn FnMut(web_sys::Event)>::new(move |_e| {
            let name = get("join-name")
                .and_then(|e| e.dyn_into::<HtmlInputElement>().ok())
                .map(|i| i.value())
                .unwrap_or_default();
            let name = if name.trim().is_empty() {
                player_name()
            } else {
                name.trim().to_string()
            };
            let raw = with_state(|st| st.join_avatar_raw.clone());
            let is_gif = raw.as_ref().map(|r| r.starts_with("data:image/gif")).unwrap_or(false);
            let has_img = with_state(|st| st.join_avatar_img.is_some()) && !is_gif;
            let avatar = if is_gif {
                raw.clone()
            } else if has_img {
                generate_avatar_data_url(128)
            } else {
                raw.clone()
            };
            with_state(|st| {
                st.joined = true;
                st.my_name = name.clone();
                st.my_avatar = avatar.clone();
            });
            if let Some(storage) = win().local_storage().ok().flatten() {
                let _ = storage.set_item("player_name", &name);
            }
            hide_join_overlay();
            let password = get("join-password").and_then(|e| e.dyn_into::<HtmlInputElement>().ok()).map(|i| i.value()).filter(|v| !v.trim().is_empty());
            with_state(|st| st.my_password = password.clone());
            send(&ClientMessage::Hello { name, avatar, client_id: Some(client_id()), password, lang: Some(i18n::get_lang()) });
        });
        let _ = btn.add_event_listener_with_callback("click", cb.as_ref().unchecked_ref());
        cb.forget();
    }
}

#[wasm_bindgen(start)]
pub fn start() -> Result<(), JsValue> {
    console_error_panic_hook::set_once();

    if let Some(storage) = win().local_storage().ok().flatten() {
        if let Ok(Some(lang)) = storage.get_item("lang") {
            i18n::set_lang(&lang);
        }
    }

    if let Some(canvas) = get("board").and_then(|e| e.dyn_into::<HtmlCanvasElement>().ok()) {
        if let Ok(Some(ctx)) = canvas.get_context("2d") {
            if let Ok(ctx) = ctx.dyn_into::<CanvasRenderingContext2d>() {
                with_state(|st| st.ctx = Some(ctx));
            }
        }
    }

    setup_palette();
    setup_tools();
    setup_size_slider();
    setup_theme_swatches();
    setup_inputs();
    setup_overlay_delegation();
    setup_canvas_events();
    setup_buttons();
    setup_nav();
    setup_lang();
    setup_join();
    setup_config();
    setup_drawings_delegation();
    setup_players_delegation();

    refresh_tool_classes();
    refresh_palette_selection();

    connect();
    Ok(())
}
