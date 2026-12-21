use std::cell::RefCell;
use wasm_bindgen::prelude::*;

const PT_BR: &str = include_str!("../../locales/pt-BR.json");
const EN: &str = include_str!("../../locales/en.json");

thread_local! {
    static CURRENT_LANG: RefCell<String> = RefCell::new("pt-BR".to_string());
    static PT_BR_VALUE: RefCell<serde_json::Value> = RefCell::new(serde_json::from_str(PT_BR).unwrap_or(serde_json::json!({})));
    static EN_VALUE: RefCell<serde_json::Value> = RefCell::new(serde_json::from_str(EN).unwrap_or(serde_json::json!({})));
}

pub fn set_lang(lang: &str) {
    CURRENT_LANG.with(|c| *c.borrow_mut() = lang.to_string());
}

pub fn get_lang() -> String {
    CURRENT_LANG.with(|c| c.borrow().clone())
}

pub fn fmt(key: &str, args: &[&str]) -> String {
    let mut s = t(key);
    for a in args {
        s = s.replacen("{}", a, 1);
    }
    s
}

pub fn t(key: &str) -> String {
    let lang = get_lang();
    let value = match lang.as_str() {
        "en" => EN_VALUE.with(|v| v.borrow().get(key).and_then(|x| x.as_str()).map(|s| s.to_string())),
        _ => PT_BR_VALUE.with(|v| v.borrow().get(key).and_then(|x| x.as_str()).map(|s| s.to_string())),
    };
    if let Some(s) = value {
        return s;
    }
    // fallback to pt-BR
    PT_BR_VALUE.with(|v| v.borrow().get(key).and_then(|x| x.as_str()).map(|s| s.to_string()).unwrap_or_else(|| key.to_string()))
}

pub fn available_langs() -> &'static [&'static str] {
    &["pt-BR", "en"]
}