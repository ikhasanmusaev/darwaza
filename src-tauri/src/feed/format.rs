//! Формат ленты важных уязвимостей: подпись и строгий разбор.
//!
//! Образцы те же, что у сборщика (`server/feed/src/format.ts`), и приложение
//! строже: одно поле не прошло — отвергается вся лента. Порядок проверок:
//! размер, строка подписи, подпись над байтами после первого перевода строки,
//! и только потом JSON. Всё, что в файле, недоверенное, пока подпись не сошлась.

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use ed25519_dalek::{Signature, VerifyingKey};
use serde_json::{Map, Value};

/// Предел всего файла вместе со строкой подписи.
pub const MAX_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_ITEMS: usize = 5000;
/// Длина строки подписи: 64 байта в base64 с паддингом.
const SIGNATURE_LINE: usize = 88;
/// Выпуск из будущего дальше чем на сутки — отказ.
pub const MAX_FUTURE_SECS: i64 = 24 * 60 * 60;
/// Наибольшее целое, которое без потерь держит и JS (сборщик).
const MAX_SAFE: i64 = 9_007_199_254_740_991;

pub const LICENSE: &str = "CC-BY-SA-4.0";
/// Указание авторства из файла сверяется целиком и никогда не показывается.
pub const NOTICE: &str = "Contains data from Ubuntu OSV by Canonical Ltd. / Ubuntu Security Team \
(https://security-metadata.canonical.com/osv/), licensed under CC BY-SA 4.0 \
(https://creativecommons.org/licenses/by-sa/4.0/). Also uses facts from the \
Debian Security Tracker (https://security-tracker.debian.org/) and the CISA KEV \
catalog (CC0 1.0). The data has been selected and modified. Provided without \
warranty. This file is licensed under CC BY-SA 4.0.";

pub const SOURCE_IDS: [&str; 3] = ["debian-tracker", "ubuntu-osv", "cisa-kev"];
const SOURCE_LICENSES: [&str; 3] = ["facts-only", "CC-BY-SA-4.0", "CC0-1.0"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Release {
    Ubuntu2204,
    Ubuntu2404,
    Debian12,
    Debian13,
}

/// Порядок, в котором выпуски записаны в ленте.
pub const RELEASES: [Release; 4] = [
    Release::Ubuntu2204,
    Release::Ubuntu2404,
    Release::Debian12,
    Release::Debian13,
];

impl Release {
    pub fn as_str(self) -> &'static str {
        match self {
            Release::Ubuntu2204 => "ubuntu-22.04",
            Release::Ubuntu2404 => "ubuntu-24.04",
            Release::Debian12 => "debian-12",
            Release::Debian13 => "debian-13",
        }
    }

    pub fn parse(text: &str) -> Option<Release> {
        RELEASES.iter().copied().find(|r| r.as_str() == text)
    }

    /// Выпуск по `ID` и `VERSION_ID` из `/etc/os-release`. `ID_LIKE` не смотрим:
    /// производные дистрибутивы — «не поддерживается».
    pub fn from_os_release(id: &str, version_id: &str) -> Option<Release> {
        match (id, version_id) {
            ("ubuntu", "22.04") => Some(Release::Ubuntu2204),
            ("ubuntu", "24.04") => Some(Release::Ubuntu2404),
            ("debian", "12") => Some(Release::Debian12),
            ("debian", "13") => Some(Release::Debian13),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Critical,
    High,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeverityFrom {
    Ubuntu,
    Debian,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package {
    pub release: Release,
    /// Имя исходного пакета, не двоичного.
    pub source: String,
    /// `None` — исправления ещё нет.
    pub fixed: Option<String>,
    /// Исправление только в Ubuntu Pro; при `fixed: None` всегда `false`.
    pub pro: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub cve: String,
    pub kev: bool,
    pub severity: Option<(Severity, SeverityFrom)>,
    pub added: i64,
    pub packages: Vec<Package>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    pub id: &'static str,
    pub fetched_at: i64,
    pub ok: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Feed {
    pub seq: i64,
    pub issued_at: i64,
    pub expires_at: i64,
    pub sources: Vec<Source>,
    pub items: Vec<Item>,
}

/// Почему лента не принята. Только коды: в журнал уходят они, без содержимого.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reject {
    /// Открытых ключей в программе нет: до криптографии не доходим.
    NoKeys,
    TooBig,
    SignatureLine,
    Signature,
    Json,
    /// Что именно не по формату — короткая метка без данных из файла.
    Format(&'static str),
}

impl Reject {
    pub fn code(self) -> String {
        match self {
            Reject::NoKeys => "no_keys".into(),
            Reject::TooBig => "too_big".into(),
            Reject::SignatureLine => "signature_line".into(),
            Reject::Signature => "signature".into(),
            Reject::Json => "json".into(),
            Reject::Format(what) => format!("format:{what}"),
        }
    }
}

/// Открыть ленту: размер, подпись любым из ключей, строгий разбор.
/// Ключей нет — отказ до любой криптографии.
pub fn open(bytes: &[u8], keys: &[[u8; 32]]) -> Result<Feed, Reject> {
    if keys.is_empty() {
        return Err(Reject::NoKeys);
    }
    if bytes.len() > MAX_BYTES {
        return Err(Reject::TooBig);
    }
    let split = bytes
        .iter()
        .position(|&b| b == b'\n')
        .ok_or(Reject::SignatureLine)?;
    let (line, rest) = (&bytes[..split], &bytes[split + 1..]);
    if line.len() != SIGNATURE_LINE {
        return Err(Reject::SignatureLine);
    }
    let raw = STANDARD.decode(line).map_err(|_| Reject::SignatureLine)?;
    let raw: [u8; 64] = raw.try_into().map_err(|_| Reject::SignatureLine)?;
    let signature = Signature::from_bytes(&raw);
    // `verify_strict`: отвергает слабые ключи и неканоничные подписи.
    let signed = keys.iter().any(|key| {
        VerifyingKey::from_bytes(key)
            .map(|k| k.verify_strict(rest, &signature).is_ok())
            .unwrap_or(false)
    });
    if !signed {
        return Err(Reject::Signature);
    }
    let value: Value = serde_json::from_slice(rest).map_err(|_| Reject::Json)?;
    check(&value)
}

fn only(object: &Map<String, Value>, keys: &[&str]) -> bool {
    object.len() == keys.len() && keys.iter().all(|k| object.contains_key(*k))
}

fn time(value: Option<&Value>) -> Option<i64> {
    value
        .and_then(Value::as_i64)
        .filter(|&n| n > 0 && n <= MAX_SAFE)
}

/// `^CVE-\d{4}-\d{4,7}$`
pub fn valid_cve(text: &str) -> bool {
    let Some(rest) = text.strip_prefix("CVE-") else {
        return false;
    };
    let Some((year, number)) = rest.split_once('-') else {
        return false;
    };
    year.len() == 4
        && year.bytes().all(|b| b.is_ascii_digit())
        && (4..=7).contains(&number.len())
        && number.bytes().all(|b| b.is_ascii_digit())
}

/// `^[a-z0-9][a-z0-9+.-]{1,63}$`
pub fn valid_package(text: &str) -> bool {
    let b = text.as_bytes();
    (2..=64).contains(&b.len())
        && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit())
        && b[1..]
            .iter()
            .all(|&c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'+' | b'.' | b'-'))
}

/// `^[0-9A-Za-z.+~:-]{1,128}$`
pub fn valid_version(text: &str) -> bool {
    (1..=128).contains(&text.len())
        && text
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'+' | b'~' | b':' | b'-'))
}

fn package(value: &Value) -> Result<Package, Reject> {
    let row = value.as_object().ok_or(Reject::Format("package"))?;
    if !only(row, &["release", "source", "fixed", "pro"]) {
        return Err(Reject::Format("package_fields"));
    }
    let release = row
        .get("release")
        .and_then(Value::as_str)
        .and_then(Release::parse)
        .ok_or(Reject::Format("release"))?;
    let source = row
        .get("source")
        .and_then(Value::as_str)
        .filter(|s| valid_package(s))
        .ok_or(Reject::Format("source"))?;
    let fixed = match row.get("fixed") {
        Some(Value::Null) => None,
        Some(Value::String(v)) if valid_version(v) => Some(v.clone()),
        _ => return Err(Reject::Format("fixed")),
    };
    let pro = row
        .get("pro")
        .and_then(Value::as_bool)
        .ok_or(Reject::Format("pro"))?;
    if pro && fixed.is_none() {
        return Err(Reject::Format("pro"));
    }
    Ok(Package {
        release,
        source: source.to_string(),
        fixed,
        pro,
    })
}

fn item(value: &Value) -> Result<Item, Reject> {
    let row = value.as_object().ok_or(Reject::Format("item"))?;
    if !only(row, &["cve", "kev", "severity", "severityFrom", "added", "packages"]) {
        return Err(Reject::Format("item_fields"));
    }
    let cve = row
        .get("cve")
        .and_then(Value::as_str)
        .filter(|s| valid_cve(s))
        .ok_or(Reject::Format("cve"))?;
    let kev = row
        .get("kev")
        .and_then(Value::as_bool)
        .ok_or(Reject::Format("kev"))?;
    // Оба null или оба заданы; оба null — только у записи из KEV.
    let severity = match (row.get("severity"), row.get("severityFrom")) {
        (Some(Value::Null), Some(Value::Null)) => {
            if !kev {
                return Err(Reject::Format("unrated_not_kev"));
            }
            None
        }
        (Some(Value::String(s)), Some(Value::String(f))) => {
            let severity = match s.as_str() {
                "critical" => Severity::Critical,
                "high" => Severity::High,
                _ => return Err(Reject::Format("severity")),
            };
            let from = match f.as_str() {
                "ubuntu" => SeverityFrom::Ubuntu,
                "debian" => SeverityFrom::Debian,
                _ => return Err(Reject::Format("severity_from")),
            };
            Some((severity, from))
        }
        _ => return Err(Reject::Format("severity")),
    };
    let added = time(row.get("added")).ok_or(Reject::Format("added"))?;
    let list = row
        .get("packages")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
        .ok_or(Reject::Format("packages"))?;
    let mut packages = Vec::with_capacity(list.len());
    for entry in list {
        packages.push(package(entry)?);
    }
    // По возрастанию пары «выпуск и пакет», без повторов; сравнение побайтное.
    let keys: Vec<String> = packages
        .iter()
        .map(|p| format!("{} {}", p.release.as_str(), p.source))
        .collect();
    if !ascending(&keys) {
        return Err(Reject::Format("package_order"));
    }
    Ok(Item {
        cve: cve.to_string(),
        kev,
        severity,
        added,
        packages,
    })
}

fn ascending<T: AsRef<[u8]>>(keys: &[T]) -> bool {
    keys.windows(2).all(|w| w[0].as_ref() < w[1].as_ref())
}

fn check(value: &Value) -> Result<Feed, Reject> {
    let feed = value.as_object().ok_or(Reject::Format("not_object"))?;
    if !only(
        feed,
        &[
            "format", "seq", "issuedAt", "expiresAt", "license", "modified", "notice", "sources",
            "releases", "items",
        ],
    ) {
        return Err(Reject::Format("feed_fields"));
    }
    if feed.get("format").and_then(Value::as_i64) != Some(1) {
        return Err(Reject::Format("format"));
    }
    let seq = time(feed.get("seq"));
    let issued_at = time(feed.get("issuedAt"));
    let expires_at = time(feed.get("expiresAt"));
    let (Some(seq), Some(issued_at), Some(expires_at)) = (seq, issued_at, expires_at) else {
        return Err(Reject::Format("time"));
    };
    if expires_at <= issued_at {
        return Err(Reject::Format("expires_before_issued"));
    }
    if feed.get("license").and_then(Value::as_str) != Some(LICENSE)
        || feed.get("modified").and_then(Value::as_bool) != Some(true)
        || feed.get("notice").and_then(Value::as_str) != Some(NOTICE)
    {
        return Err(Reject::Format("license"));
    }
    let releases_ok = feed
        .get("releases")
        .and_then(Value::as_array)
        .is_some_and(|a| {
            a.len() == RELEASES.len()
                && a.iter()
                    .zip(RELEASES)
                    .all(|(v, r)| v.as_str() == Some(r.as_str()))
        });
    if !releases_ok {
        return Err(Reject::Format("releases"));
    }
    let list = feed
        .get("sources")
        .and_then(Value::as_array)
        .filter(|a| a.len() == SOURCE_IDS.len())
        .ok_or(Reject::Format("sources"))?;
    let mut sources = Vec::with_capacity(list.len());
    for (index, entry) in list.iter().enumerate() {
        let row = entry.as_object().ok_or(Reject::Format("source_row"))?;
        if !only(row, &["id", "fetchedAt", "ok", "license"]) {
            return Err(Reject::Format("source_fields"));
        }
        if row.get("id").and_then(Value::as_str) != Some(SOURCE_IDS[index]) {
            return Err(Reject::Format("source_id"));
        }
        if row.get("license").and_then(Value::as_str) != Some(SOURCE_LICENSES[index]) {
            return Err(Reject::Format("source_license"));
        }
        let fetched_at = time(row.get("fetchedAt")).ok_or(Reject::Format("source_time"))?;
        let ok = row
            .get("ok")
            .and_then(Value::as_bool)
            .ok_or(Reject::Format("source_ok"))?;
        sources.push(Source {
            id: SOURCE_IDS[index],
            fetched_at,
            ok,
        });
    }
    let list = feed
        .get("items")
        .and_then(Value::as_array)
        .filter(|a| a.len() <= MAX_ITEMS)
        .ok_or(Reject::Format("items"))?;
    let mut items = Vec::with_capacity(list.len());
    for entry in list {
        items.push(item(entry)?);
    }
    let cves: Vec<&str> = items.iter().map(|i| i.cve.as_str()).collect();
    if !ascending(&cves) {
        return Err(Reject::Format("item_order"));
    }
    Ok(Feed {
        seq,
        issued_at,
        expires_at,
        sources,
        items,
    })
}

/// Как лента выглядит по времени.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Age {
    Fresh,
    /// Срок годности вышел: сверка не делается, человеку — «лента устарела».
    Expired,
    /// Выпущена позже чем через сутки от нашего времени: отказ.
    FromFuture,
}

pub fn age(feed: &Feed, now: i64) -> Age {
    if feed.issued_at > now.saturating_add(MAX_FUTURE_SECS) {
        Age::FromFuture
    } else if feed.expires_at <= now {
        Age::Expired
    } else {
        Age::Fresh
    }
}

#[cfg(test)]
pub(crate) mod fixtures {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    /// Тестовый ключ живёт только в тестах и в выпускную сборку не попадает.
    pub fn signing_key(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    pub fn public(seed: u8) -> [u8; 32] {
        signing_key(seed).verifying_key().to_bytes()
    }

    pub fn sample_json() -> String {
        serde_json::json!({
            "format": 1,
            "seq": 1_700_000_000i64,
            "issuedAt": 1_700_000_000i64,
            "expiresAt": 1_700_000_000i64 + 14 * 86_400,
            "license": LICENSE,
            "modified": true,
            "notice": NOTICE,
            "sources": [
                {"id": "debian-tracker", "fetchedAt": 1_699_999_000i64, "ok": true, "license": "facts-only"},
                {"id": "ubuntu-osv", "fetchedAt": 1_699_999_000i64, "ok": true, "license": "CC-BY-SA-4.0"},
                {"id": "cisa-kev", "fetchedAt": 1_699_999_000i64, "ok": true, "license": "CC0-1.0"},
            ],
            "releases": ["ubuntu-22.04", "ubuntu-24.04", "debian-12", "debian-13"],
            "items": [
                {
                    "cve": "CVE-2024-1111", "kev": false, "severity": "high",
                    "severityFrom": "ubuntu", "added": 1_699_000_000i64,
                    "packages": [
                        {"release": "debian-12", "source": "openssl", "fixed": "3.0.15-1", "pro": false},
                        {"release": "ubuntu-24.04", "source": "openssl", "fixed": null, "pro": false},
                    ],
                },
                {
                    "cve": "CVE-2024-2222", "kev": true, "severity": null,
                    "severityFrom": null, "added": 1_699_100_000i64,
                    "packages": [
                        {"release": "ubuntu-22.04", "source": "linux", "fixed": "5.15.0-100.110", "pro": true},
                    ],
                },
            ],
        })
        .to_string()
    }

    /// Подписанный файл: строка подписи и точные байты после неё.
    pub fn signed(json: &str, seed: u8) -> Vec<u8> {
        let signature = signing_key(seed).sign(json.as_bytes());
        let mut out = STANDARD.encode(signature.to_bytes()).into_bytes();
        out.push(b'\n');
        out.extend_from_slice(json.as_bytes());
        out
    }
}

#[cfg(test)]
mod tests {
    use super::fixtures::*;
    use super::*;

    fn mutate(edit: impl FnOnce(&mut Value)) -> String {
        let mut value: Value = serde_json::from_str(&sample_json()).unwrap();
        edit(&mut value);
        value.to_string()
    }

    fn accepted(json: &str) -> Result<Feed, Reject> {
        open(&signed(json, 7), &[public(7)])
    }

    #[test]
    fn a_signed_sample_opens_and_is_read_exactly() {
        let feed = accepted(&sample_json()).unwrap();
        assert_eq!(feed.seq, 1_700_000_000);
        assert_eq!(feed.items.len(), 2);
        assert_eq!(feed.items[0].packages[0].release, Release::Debian12);
        assert_eq!(feed.items[1].severity, None);
        assert!(feed.items[1].packages[0].pro);
        assert_eq!(feed.sources[0].id, "debian-tracker");
    }

    /// Файл подписан настоящим сборщиком (OpenSSL), а не библиотекой, которой мы
    /// проверяем: тесты выше сравнивают её с ней самой. Ключ одноразовый.
    #[test]
    fn a_file_signed_by_the_real_builder_opens() {
        let file = include_bytes!("testdata/sample-feed.txt");
        let key: [u8; 32] = STANDARD
            .decode(include_str!("testdata/sample-feed.pub").trim())
            .unwrap()
            .try_into()
            .unwrap();

        let feed = open(file, &[key]).unwrap();
        assert_eq!(feed.issued_at, 1_800_000_000);
        assert_eq!(age(&feed, 1_800_000_000 + 3_600), Age::Fresh);
        assert_eq!(age(&feed, 1_800_000_000 + 15 * 86_400), Age::Expired);

        let mut spoiled = file.to_vec();
        let last = spoiled.len() - 2;
        spoiled[last] ^= 1;
        assert_eq!(open(&spoiled, &[key]), Err(Reject::Signature));
    }

    #[test]
    fn without_keys_nothing_is_opened_before_any_cryptography() {
        assert_eq!(open(&signed(&sample_json(), 7), &[]), Err(Reject::NoKeys));
        // Даже мусор: отказ тот же, и он первый.
        assert_eq!(open(b"", &[]), Err(Reject::NoKeys));
    }

    #[test]
    fn the_reserve_key_opens_and_a_foreign_key_does_not() {
        let file = signed(&sample_json(), 9);
        assert!(open(&file, &[public(7), public(9)]).is_ok());
        assert_eq!(open(&file, &[public(7)]), Err(Reject::Signature));
    }

    #[test]
    fn one_changed_byte_after_the_first_newline_breaks_the_signature() {
        let mut file = signed(&sample_json(), 7);
        let last = file.len() - 2;
        file[last] ^= 1;
        assert_eq!(open(&file, &[public(7)]), Err(Reject::Signature));
    }

    #[test]
    fn a_broken_signature_line_is_refused_before_json() {
        let good = signed(&sample_json(), 7);
        // Без перевода строки.
        assert_eq!(open(b"abc", &[public(7)]), Err(Reject::SignatureLine));
        // Строка не в 88 знаков.
        let mut short = good.clone();
        short.remove(0);
        assert_eq!(open(&short, &[public(7)]), Err(Reject::SignatureLine));
        // Не base64.
        let mut bad = good.clone();
        bad[0] = b'!';
        assert_eq!(open(&bad, &[public(7)]), Err(Reject::SignatureLine));
    }

    #[test]
    fn the_size_limit_counts_the_whole_file() {
        let big = vec![b'a'; MAX_BYTES + 1];
        assert_eq!(open(&big, &[public(7)]), Err(Reject::TooBig));
    }

    #[test]
    fn signed_garbage_is_not_json() {
        assert_eq!(accepted("not json"), Err(Reject::Json));
    }

    #[test]
    fn any_deviation_from_the_format_rejects_the_whole_feed() {
        let cases: Vec<(&str, Box<dyn Fn(&mut Value)>)> = vec![
            ("feed_fields", Box::new(|v| { v["extra"] = 1.into(); })),
            ("format", Box::new(|v| { v["format"] = 2.into(); })),
            ("time", Box::new(|v| { v["seq"] = 0.into(); })),
            ("expires_before_issued", Box::new(|v| { v["expiresAt"] = v["issuedAt"].clone(); })),
            ("license", Box::new(|v| { v["license"] = "MIT".into(); })),
            ("license", Box::new(|v| { v["notice"] = "x".into(); })),
            ("releases", Box::new(|v| { v["releases"] = serde_json::json!(["debian-12"]); })),
            ("sources", Box::new(|v| { v["sources"].as_array_mut().unwrap().pop(); })),
            ("source_id", Box::new(|v| { v["sources"].as_array_mut().unwrap().swap(0, 1); })),
            ("source_license", Box::new(|v| { v["sources"][2]["license"] = "CC-BY-SA-4.0".into(); })),
            ("item_fields", Box::new(|v| { v["items"][0]["note"] = "x".into(); })),
            ("cve", Box::new(|v| { v["items"][0]["cve"] = "cve-2024-1".into(); })),
            ("item_order", Box::new(|v| { v["items"].as_array_mut().unwrap().swap(0, 1); })),
            ("severity", Box::new(|v| { v["items"][0]["severityFrom"] = Value::Null; })),
            ("unrated_not_kev", Box::new(|v| {
                v["items"][0]["severity"] = Value::Null;
                v["items"][0]["severityFrom"] = Value::Null;
            })),
            ("package_order", Box::new(|v| { v["items"][0]["packages"].as_array_mut().unwrap().swap(0, 1); })),
            ("pro", Box::new(|v| { v["items"][0]["packages"][1]["pro"] = true.into(); })),
            ("source", Box::new(|v| { v["items"][0]["packages"][0]["source"] = "Open SSL".into(); })),
            ("fixed", Box::new(|v| { v["items"][0]["packages"][0]["fixed"] = "1 2".into(); })),
            ("release", Box::new(|v| { v["items"][0]["packages"][0]["release"] = "fedora-40".into(); })),
            ("packages", Box::new(|v| { v["items"][0]["packages"] = serde_json::json!([]); })),
        ];
        for (want, edit) in cases {
            let got = accepted(&mutate(edit));
            assert_eq!(got, Err(Reject::Format(want)), "{want}");
        }
    }

    #[test]
    fn a_missing_key_is_a_deviation_even_when_the_value_would_be_null() {
        let json = mutate(|v| {
            v["items"][0]["packages"][1].as_object_mut().unwrap().remove("fixed");
        });
        assert_eq!(accepted(&json), Err(Reject::Format("package_fields")));
    }

    #[test]
    fn too_many_items_are_refused() {
        let json = mutate(|v| {
            let template = v["items"][0].clone();
            let items = v["items"].as_array_mut().unwrap();
            items.clear();
            for n in 0..=MAX_ITEMS {
                let mut item = template.clone();
                item["cve"] = format!("CVE-2024-{:07}", n).into();
                items.push(item);
            }
        });
        assert_eq!(accepted(&json), Err(Reject::Format("items")));
    }

    #[test]
    fn patterns_match_the_builders_regular_expressions() {
        assert!(valid_cve("CVE-2024-1234") && valid_cve("CVE-2024-1234567"));
        assert!(!valid_cve("CVE-2024-123") && !valid_cve("CVE-2024-12345678"));
        assert!(!valid_cve("CVE-24-1234") && !valid_cve("CVE-2024-12a4"));
        assert!(valid_package("ab") && valid_package("libssl3") && valid_package("g++-12"));
        assert!(!valid_package("a") && !valid_package("-ab") && !valid_package("Ab"));
        assert!(!valid_package(&"a".repeat(65)) && valid_package(&"a".repeat(64)));
        assert!(valid_version("1:3.0.15-1~deb12u1") && !valid_version("") && !valid_version("1 2"));
        assert!(!valid_version(&"1".repeat(129)) && valid_version(&"1".repeat(128)));
        // Перевод строки в конце не проходит (в отличие от `$` без флага в других языках).
        assert!(!valid_cve("CVE-2024-1234\n") && !valid_package("ab\n"));
    }

    #[test]
    fn age_names_the_expired_and_the_far_future() {
        let feed = accepted(&sample_json()).unwrap();
        assert_eq!(age(&feed, feed.issued_at + 1), Age::Fresh);
        assert_eq!(age(&feed, feed.expires_at), Age::Expired);
        assert_eq!(age(&feed, feed.issued_at - MAX_FUTURE_SECS - 1), Age::FromFuture);
        assert_eq!(age(&feed, feed.issued_at - MAX_FUTURE_SECS), Age::Fresh);
    }

    #[test]
    fn the_os_release_is_taken_from_id_and_version_only() {
        assert_eq!(Release::from_os_release("ubuntu", "24.04"), Some(Release::Ubuntu2404));
        assert_eq!(Release::from_os_release("debian", "13"), Some(Release::Debian13));
        assert_eq!(Release::from_os_release("linuxmint", "22"), None);
        assert_eq!(Release::from_os_release("ubuntu", "20.04"), None);
    }
}
