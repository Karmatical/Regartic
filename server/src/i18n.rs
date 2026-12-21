const PT_BR: &str = include_str!("../../locales/pt-BR.json");
const EN: &str = include_str!("../../locales/en.json");

pub fn t(lang: &str, key: &str) -> String {
    let value = match lang {
        "en" => parse(EN).get(key).and_then(|x| x.as_str()).map(|s| s.to_string()),
        _ => parse(PT_BR).get(key).and_then(|x| x.as_str()).map(|s| s.to_string()),
    };
    if let Some(s) = value {
        return s;
    }
    parse(PT_BR)
        .get(key)
        .and_then(|x| x.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| key.to_string())
}

pub fn fmt(lang: &str, key: &str, args: &[&str]) -> String {
    let mut s = t(lang, key);
    for a in args {
        s = s.replacen("{}", a, 1);
    }
    s
}

fn parse(raw: &str) -> serde_json::Value {
    serde_json::from_str(raw).unwrap_or(serde_json::json!({}))
}