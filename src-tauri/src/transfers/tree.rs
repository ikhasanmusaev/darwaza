//! Передача файла или папки целиком между любыми двумя сторонами (#sftp-tree).
//!
//! Сторона — компьютер или сервер по SFTP. Движок не знает, какая именно: ему
//! нужен только `TreeFs`. Поэтому один и тот же код ходит по дереву, создаёт
//! папки и гонит содержимое **потоком** в обе стороны и между двумя серверами —
//! без промежуточных файлов на диске.
//!
//! Правила, ради которых это написано так, а не проще:
//! - **ничего не затирается без спроса**: по умолчанию верхняя папка (или файл)
//!   получает свободное имя `имя (2)`, а всё внутри кладётся в только что
//!   созданное место. Заменить можно только явно (`OnConflict::Replace`), и тогда
//!   новый файл сначала целиком пишется рядом во временный, а прежний
//!   подменяется им в самом конце: обрыв или отмена прежний файл не трогают;
//! - **символические ссылки не обходятся и не копируются**: по ссылке можно
//!   выйти из выбранной папки (на `/` или в чужой каталог), а копия ссылки
//!   на другом конце означала бы совсем другое;
//! - **оборвавшийся файл не остаётся**: недокопированный файл выглядит целым,
//!   поэтому на ошибке и при отмене он удаляется; уже скопированные до него
//!   остаются, и об этом говорит итог;
//! - **ошибка называет файл**, на котором всё остановилось.
//!
//! Здесь же удаление папки с содержимым (#127): тот же обход, те же стороны.
//! Ссылка удаляется сама, а не то, на что она указывает.

use async_trait::async_trait;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

const CHUNK: usize = 32 * 1024;
/// Сколько **небольших** файлов копируется одновременно (#265). Каждый файл —
/// это открытие, запись и закрытие, то есть несколько круговых путей: по
/// одному тысяча мелочей на далёком сервере шла бы минутами.
const SMALL_FILES_AT_ONCE: usize = 4;
/// Большой файл читается конвейером из многих дескрипторов
/// (`sftp::fast_read`), и несколько таких разом упёрлись бы в лимит открытых
/// дескрипторов `sftp-server`. Поэтому большие идут по одному.
const BIG_FILE: u64 = crate::sftp::fast_read::MIN_PARALLEL;
/// Предохранители: дерево, которого человек не ожидал, не должно подвесить
/// приложение и забить диск.
const MAX_ENTRIES: usize = 200_000;
const MAX_DEPTH: usize = 64;

/// Что делать, если в папке назначения уже есть запись с таким именем.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OnConflict {
    /// Положить рядом под свободным именем `имя (2)`.
    #[default]
    Rename,
    /// Файл заменить, папку слить: что совпало по имени — заменить, остальное
    /// в ней не трогать.
    Replace,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeKind {
    Dir,
    File,
    /// Ссылка, устройство, сокет — не копируется.
    Other,
}

#[derive(Debug, Clone)]
pub struct Node {
    pub name: String,
    pub kind: NodeKind,
    pub size: u64,
}

/// Одна сторона передачи.
#[async_trait]
pub trait TreeFs: Send + Sync {
    /// Склеить путь папки и имени по правилам этой стороны.
    fn join(&self, dir: &str, name: &str) -> String;
    async fn kind_of(&self, path: &str) -> Result<Option<(NodeKind, u64)>, String>;
    async fn list(&self, dir: &str) -> Result<Vec<Node>, String>;
    async fn mkdir(&self, path: &str) -> Result<(), String>;
    async fn open_read(&self, path: &str) -> Result<Box<dyn AsyncRead + Unpin + Send>, String>;
    async fn create_write(&self, path: &str) -> Result<Box<dyn AsyncWrite + Unpin + Send>, String>;
    /// Удалить файл или ссылку (саму ссылку, не цель).
    async fn remove_file(&self, path: &str) -> Result<(), String>;
    /// Удалить пустую папку.
    async fn remove_dir(&self, path: &str) -> Result<(), String>;
    /// Поставить готовый `tmp` на место `target`, который уже есть. Прежний
    /// файл должен остаться целым, если подменить не вышло.
    async fn replace_with(&self, tmp: &str, target: &str) -> Result<(), String>;
    /// Эта сторона — сервер: файлы, пришедшие с неё, чужие (#303, #304).
    fn is_remote(&self) -> bool {
        false
    }
    /// Эта сторона — файловая система компьютера: имя с `\` там может
    /// оказаться разделителем пути, а итоговый путь обязан остаться внутри
    /// выбранной папки.
    fn is_computer(&self) -> bool {
        false
    }
    /// Пометить готовый файл как скачанный извне. Где метки нет — ничего.
    fn mark_downloaded(&self, _path: &str) {}
}

/// Ошибка с путём, на котором остановились.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeError {
    /// Путь относительно выбранной папки; для одиночного файла — его имя.
    pub path: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Done { files: usize, bytes: u64, skipped: usize, dest: String },
    Cancelled { files: usize },
}

#[derive(Debug, Clone)]
pub struct Progress {
    pub transferred: u64,
    /// Полный размер дерева, известен после обхода.
    pub total: Option<u64>,
    /// Файл, который копируется сейчас.
    pub current: String,
}

/// Причина отказа, когда сервер прислал недопустимое имя. По ней команда
/// отличает этот отказ от прочих и отдаёт отдельный код.
pub const UNSAFE_NAME: &str = "недопустимое имя записи";

/// Причина отказа: имя обычное, но на Windows (приёмник — компьютер) в нём
/// знак `\` или `:`. Не угроза, а несовместимость: человеку говорим
/// «переименуйте», а не «проверьте сервер».
pub const NAME_NOT_FOR_WINDOWS: &str = "имя не подходит для Windows";

/// Имя, которому не место в дереве: пустое, `.`, `..`, с `/` или нулевым
/// байтом. Сервер сам выбирает, что прислать в списке папки; такое имя вывело
/// бы запись за пределы выбранной папки.
pub fn name_is_unsafe(name: &str) -> bool {
    name.is_empty() || name == "." || name == ".." || name.contains(['/', '\0'])
}

/// Имя, которое Windows не примет как обычный файл: `\` (разделитель), `:`
/// (диск или поток NTFS) или служебное имя устройства. Чистая функция: проверяется
/// на любой системе, применяется только на Windows (`name_breaks_windows_path`).
///
/// Устройства (CON, PRN, AUX, NUL, CONIN$, CONOUT$, COM0–9, LPT0–9 и их
/// варианты с верхними индексами ¹²³) занимают имя вместе с любым расширением:
/// `aux.c` там — не файл, а запись в устройство. На Windows 11 строго это
/// осталось у NUL, но старые системы живы, и отказ безвреден.
pub fn windows_forbids(name: &str) -> bool {
    if name.contains(['\\', ':']) {
        return true;
    }
    let stem = name.split('.').next().unwrap_or("").trim_end().to_uppercase();
    if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$") {
        return true;
    }
    let mut chars = stem.chars();
    let head: String = chars.by_ref().take(3).collect();
    let digit = chars.next();
    (head == "COM" || head == "LPT")
        && chars.next().is_none()
        && matches!(digit, Some('0'..='9' | '¹' | '²' | '³'))
}

/// Только Windows: на Linux и macOS `\` и `:` — обычные буквы, и такие имена
/// бывают (юниты systemd `mnt-data\x2ddisk.mount`, файлы из архивов с Windows),
/// как и файл `nul` или `com1`. Между серверами это тоже не отвергается; риск
/// остаётся, только если приёмник — Windows.
fn name_breaks_windows_path(name: &str) -> bool {
    cfg!(windows) && windows_forbids(name)
}

/// То же и для записи на компьютер: там `\` тоже разделитель (Windows).
pub fn name_is_unsafe_for(fs: &dyn TreeFs, name: &str) -> bool {
    name_refusal_for(fs, name).is_some()
}

/// Почему имя не берём: общая причина (`UNSAFE_NAME`) или только Windows
/// (`NAME_NOT_FOR_WINDOWS`). `None` — имя годится.
fn name_refusal_for(fs: &dyn TreeFs, name: &str) -> Option<&'static str> {
    if name_is_unsafe(name) {
        Some(UNSAFE_NAME)
    } else if fs.is_computer() && name_breaks_windows_path(name) {
        Some(NAME_NOT_FOR_WINDOWS)
    } else {
        None
    }
}

struct Plan {
    /// Папки, родители раньше детей. Пути относительные, через `/`.
    dirs: Vec<String>,
    files: Vec<(String, u64)>,
    /// Ссылки, устройства, сокеты: внутрь не ходим, копировать не копируем,
    /// а при удалении удаляем саму запись.
    others: Vec<String>,
}

/// Путь `rel` внутри `root`. Часть `.` или `..` (или с разделителем) — отказ:
/// второй рубеж на случай, если имя прошло мимо проверки списка.
fn under(fs: &dyn TreeFs, root: &str, rel: &str) -> Result<String, String> {
    let mut path = root.to_string();
    for part in rel.split('/').filter(|p| !p.is_empty()) {
        if name_is_unsafe(part) {
            return Err(UNSAFE_NAME.to_string());
        }
        path = fs.join(&path, part);
    }
    Ok(path)
}

/// Итоговый путь на компьютере остался внутри папки назначения: без `..` и
/// с тем же началом. На сервере проверять нечего — там выход за папку не
/// расширяет ничьих прав, кроме прав самой записи, а имена уже проверены.
fn stays_inside(fs: &dyn TreeFs, top: &str, path: &str) -> bool {
    if !fs.is_computer() {
        return true;
    }
    // Проверяется только остаток после выбранной папки: `..` в самой папке
    // человек мог набрать руками, и это не вина сервера.
    match std::path::Path::new(path).strip_prefix(top) {
        Ok(rest) => rest
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_))),
        Err(_) => false,
    }
}

fn join_rel(rel: &str, name: &str) -> String {
    if rel.is_empty() {
        name.to_string()
    } else {
        format!("{rel}/{name}")
    }
}

/// Папка и имя записи относительно `top`: `a/b/two.txt` → (`top/a/b`, `two.txt`).
fn split_target(fs: &dyn TreeFs, top: &str, rel: &str) -> Result<(String, String), String> {
    Ok(match rel.rsplit_once('/') {
        Some((dir, name)) => (under(fs, top, dir)?, name.to_string()),
        None => (top.to_string(), rel.to_string()),
    })
}

/// Имя временного файла рядом с заменяемым: скрытое и с меткой, чтобы
/// оставшееся после сбоя питания было видно, чьё оно.
fn temp_name(name: &str) -> String {
    let tag = uuid::Uuid::new_v4().simple().to_string();
    format!(".{name}.{}.darwaza-part", &tag[..8])
}

/// Обход источника: сколько папок, файлов и байт. Внутрь ссылок не заходит.
async fn scan(src: &dyn TreeFs, root: &str, cancel: &AtomicBool) -> Result<Plan, TreeError> {
    let mut plan = Plan { dirs: Vec::new(), files: Vec::new(), others: Vec::new() };
    // Очередь, а не рекурсия: так родители гарантированно идут раньше детей.
    let mut queue = std::collections::VecDeque::from([String::new()]);
    while let Some(rel) = queue.pop_front() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        if rel.split('/').filter(|p| !p.is_empty()).count() >= MAX_DEPTH {
            return Err(TreeError { path: rel, message: "слишком глубокая вложенность".into() });
        }
        let dir = under(src, root, &rel)
            .map_err(|message| TreeError { path: rel.clone(), message })?;
        let nodes = src
            .list(&dir)
            .await
            .map_err(|message| TreeError { path: rel.clone(), message })?;
        for node in nodes {
            // Имя пришло от стороны, которой мы не доверяем: недопустимое —
            // отказ всей передачи, а не пропуск (человек должен знать, что
            // дерево скопировано не целиком или сервер ведёт себя странно).
            if name_is_unsafe(&node.name) {
                return Err(TreeError {
                    path: join_rel(&rel, &node.name.replace('\0', "?")),
                    message: UNSAFE_NAME.into(),
                });
            }
            let child = join_rel(&rel, &node.name);
            match node.kind {
                NodeKind::Dir => {
                    plan.dirs.push(child.clone());
                    queue.push_back(child);
                }
                NodeKind::File => plan.files.push((child, node.size)),
                NodeKind::Other => plan.others.push(child),
            }
            if plan.dirs.len() + plan.files.len() + plan.others.len() > MAX_ENTRIES {
                return Err(TreeError {
                    path: rel,
                    message: "слишком много записей в одном дереве".into(),
                });
            }
        }
    }
    Ok(plan)
}

/// Свободное имя в папке назначения: `имя`, `имя (2)`, `имя (3)`…
async fn free_name(dst: &dyn TreeFs, dir: &str, name: &str) -> Result<String, String> {
    if dst.kind_of(&dst.join(dir, name)).await?.is_none() {
        return Ok(name.to_string());
    }
    // Расширение не трогаем у папок, у файлов вставляем номер перед ним.
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    for n in 2..1000 {
        let candidate = format!("{stem} ({n}){ext}");
        if dst.kind_of(&dst.join(dir, &candidate)).await?.is_none() {
            return Ok(candidate);
        }
    }
    Err(format!("не нашлось свободного имени для {name}"))
}

/// Нужно ли бросить копирование: человек отменил или уже упал другой файл.
fn should_stop(cancel: &AtomicBool, failed: &AtomicBool) -> bool {
    cancel.load(Ordering::Relaxed) || failed.load(Ordering::Relaxed)
}

/// Скопировать один файл потоком. `Ok(false)` — брошено на середине.
/// `on_bytes` получает, сколько байт только что записано.
///
/// Недописанный файл убирается здесь же, и только если его создали мы: когда
/// создать не вышло, потому что имя уже занято, под ним лежит чужой файл —
/// возможно, тот, который сейчас пишет соседняя передача.
async fn copy_file(
    src: &dyn TreeFs,
    from: &str,
    dst: &dyn TreeFs,
    to: &str,
    cancel: &AtomicBool,
    failed: &AtomicBool,
    on_bytes: &(dyn Fn(u64) + Send + Sync),
) -> Result<bool, String> {
    let mut reader = src.open_read(from).await?;
    let mut writer = dst.create_write(to).await?;
    let written = pump(&mut *reader, &mut *writer, cancel, failed, on_bytes).await;
    drop(writer);
    if !matches!(written, Ok(true)) {
        dst.remove_file(to).await.ok();
    }
    written
}

/// Перелить содержимое. `Ok(false)` — брошено на середине.
async fn pump(
    reader: &mut (dyn AsyncRead + Unpin + Send),
    writer: &mut (dyn AsyncWrite + Unpin + Send),
    cancel: &AtomicBool,
    failed: &AtomicBool,
    on_bytes: &(dyn Fn(u64) + Send + Sync),
) -> Result<bool, String> {
    let mut buf = vec![0u8; CHUNK];
    loop {
        if should_stop(cancel, failed) {
            return Ok(false);
        }
        let n = reader.read(&mut buf).await.map_err(|e| format!("чтение: {e}"))?;
        if n == 0 {
            break;
        }
        writer.write_all(&buf[..n]).await.map_err(|e| format!("запись: {e}"))?;
        on_bytes(n as u64);
    }
    writer.flush().await.map_err(|e| format!("запись: {e}"))?;
    writer.shutdown().await.map_err(|e| format!("запись: {e}"))?;
    Ok(true)
}

type FileFuture<'a> =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<bool, TreeError>> + Send + 'a>>;

/// Всё, что нужно, чтобы скопировать один файл дерева.
struct FileCopy<'a, 'p> {
    src: &'a dyn TreeFs,
    src_path: &'a str,
    name: &'a str,
    is_dir: bool,
    dst: &'a dyn TreeFs,
    dst_dir: &'a str,
    top: &'a str,
    merging: bool,
    cancel: &'a AtomicBool,
    failed: &'a AtomicBool,
    progress: &'a std::sync::Mutex<(u64, &'p mut (dyn FnMut(Progress) + Send))>,
    total: u64,
}

impl FileCopy<'_, '_> {
    /// Скопировать файл `rel` (пустой для одиночного файла). `Ok(true)` —
    /// скопирован целиком, `Ok(false)` — брошен: отменили или упал другой.
    /// Недокопированный файл убирается в обоих случаях.
    async fn copy(&self, rel: &str) -> Result<bool, TreeError> {
        let shown = if self.is_dir { rel.to_string() } else { self.name.to_string() };
        let fail = |message: String| TreeError { path: shown.clone(), message };
        let from = if self.is_dir {
            under(self.src, self.src_path, rel).map_err(fail)?
        } else {
            self.src_path.to_string()
        };
        let to = if self.is_dir {
            under(self.dst, self.top, rel).map_err(fail)?
        } else {
            self.top.to_string()
        };
        if !stays_inside(self.dst, self.top, &to) {
            return Err(fail(UNSAFE_NAME.into()));
        }
        let on_bytes = |n: u64| {
            let mut guard = self.progress.lock().unwrap_or_else(|e| e.into_inner());
            guard.0 += n;
            let done = guard.0;
            (guard.1)(Progress {
                transferred: done,
                total: Some(self.total),
                current: shown.clone(),
            });
        };
        // Заменяем, только если файл там правда есть: остальное пишется как обычно.
        let replacing = self.merging
            && match self.dst.kind_of(&to).await {
                Ok(None) => false,
                Ok(Some((NodeKind::File, _))) => true,
                Ok(Some(_)) => return Err(fail("на месте файла лежит папка с тем же именем".into())),
                Err(message) => return Err(fail(message)),
            };
        let write_to = if replacing {
            let (dir, file) = if self.is_dir {
                split_target(self.dst, self.top, rel).map_err(fail)?
            } else {
                (self.dst_dir.to_string(), self.name.to_string())
            };
            self.dst.join(&dir, &temp_name(&file))
        } else {
            to.clone()
        };
        let copied = copy_file(
            self.src,
            &from,
            self.dst,
            &write_to,
            self.cancel,
            self.failed,
            &on_bytes,
        )
        .await;
        match copied {
            Ok(true) => {
                if replacing {
                    if let Err(message) = self.dst.replace_with(&write_to, &to).await {
                        self.dst.remove_file(&write_to).await.ok();
                        return Err(fail(message));
                    }
                }
                if self.src.is_remote() {
                    self.dst.mark_downloaded(&to);
                }
                Ok(true)
            }
            // Недописанное убрал сам `copy_file`: он знает, создавал ли файл.
            Ok(false) => Ok(false),
            Err(message) => Err(fail(message)),
        }
    }
}

/// Скопировать `src_path` (папку или файл) в `dst_dir` на другой стороне.
///
/// `on_progress` зовётся часто; частоту ограничивает вызывающий.
#[allow(clippy::too_many_arguments)]
pub async fn copy_tree(
    src: &dyn TreeFs,
    src_path: &str,
    name: &str,
    is_dir: bool,
    dst: &dyn TreeFs,
    dst_dir: &str,
    on_conflict: OnConflict,
    cancel: &AtomicBool,
    on_progress: &mut (dyn FnMut(Progress) + Send),
) -> Result<Outcome, TreeError> {
    let plan = if is_dir {
        let plan = scan(src, src_path, cancel).await?;
        if cancel.load(Ordering::Relaxed) {
            return Ok(Outcome::Cancelled { files: 0 });
        }
        plan
    } else {
        let size = match src.kind_of(src_path).await {
            Ok(Some((NodeKind::File, size))) => size,
            Ok(_) => {
                return Err(TreeError { path: name.into(), message: "это не обычный файл".into() })
            }
            Err(message) => return Err(TreeError { path: name.into(), message }),
        };
        Plan { dirs: Vec::new(), files: vec![(String::new(), size)], others: Vec::new() }
    };
    let total: u64 = plan.files.iter().map(|(_, s)| *s).sum();

    // Имена проверены при обходе источника; здесь — по правилам приёмника:
    // на компьютере `\` в имени с сервера мог бы стать разделителем пути.
    if let Some(why) = name_refusal_for(dst, name) {
        return Err(TreeError { path: name.into(), message: why.into() });
    }
    for rel in plan.dirs.iter().chain(plan.others.iter()).chain(plan.files.iter().map(|(r, _)| r)) {
        // Пустой `rel` — сама запись (одиночный файл): имя верхней записи
        // проверено выше, пустых частей в пути быть не должно, но и не страшно.
        if let Some(why) = rel.split('/').filter(|p| !p.is_empty()).find_map(|part| name_refusal_for(dst, part)) {
            return Err(TreeError { path: rel.clone(), message: why.into() });
        }
    }

    let top_err = |message: String| TreeError { path: name.into(), message };
    // Верхняя запись обязана остаться внутри выбранной папки: `C:x` на Windows
    // или иная причуда имени увели бы её в сторону.
    if !stays_inside(dst, dst_dir, &dst.join(dst_dir, name)) {
        return Err(top_err(UNSAFE_NAME.into()));
    }
    // `merging` — кладём поверх того, что уже лежит под этим именем.
    let (top, merging) = match on_conflict {
        OnConflict::Rename => {
            let free = free_name(dst, dst_dir, name).await.map_err(top_err)?;
            (dst.join(dst_dir, &free), false)
        }
        OnConflict::Replace => {
            let top = dst.join(dst_dir, name);
            match dst.kind_of(&top).await.map_err(top_err)? {
                None => (top, false),
                Some((NodeKind::Dir, _)) if is_dir => (top, true),
                Some((NodeKind::File, _)) if !is_dir => (top, true),
                Some(_) => {
                    return Err(top_err(if is_dir {
                        "на месте папки лежит файл с тем же именем".into()
                    } else {
                        "на месте файла лежит папка с тем же именем".into()
                    }))
                }
            }
        }
    };

    if is_dir {
        if !merging {
            dst.mkdir(&top).await.map_err(top_err)?;
        }
        for rel in &plan.dirs {
            let rel_err = |message: String| TreeError { path: rel.clone(), message };
            let path = under(dst, &top, rel).map_err(rel_err)?;
            if !stays_inside(dst, &top, &path) {
                return Err(rel_err(UNSAFE_NAME.into()));
            }
            if merging {
                match dst.kind_of(&path).await.map_err(rel_err)? {
                    None => dst.mkdir(&path).await.map_err(rel_err)?,
                    Some((NodeKind::Dir, _)) => {}
                    Some(_) => return Err(rel_err("на месте папки лежит файл с тем же именем".into())),
                }
            } else {
                dst.mkdir(&path).await.map_err(rel_err)?;
            }
        }
    }

    // Счётчик байт и сам отчёт о ходе — под одним замком: общий прогресс
    // растёт строго вперёд, хотя файлов несколько.
    let progress = std::sync::Mutex::new((0u64, on_progress));
    let failed = AtomicBool::new(false);
    let context = FileCopy {
        src,
        src_path,
        name,
        is_dir,
        dst,
        dst_dir,
        top: &top,
        merging,
        cancel,
        failed: &failed,
        progress: &progress,
        total,
    };

    let mut copied = 0usize;
    let mut first_error: Option<TreeError> = None;
    let mut next = 0usize;
    // `true` — идёт большой файл: с ним никто не соседствует.
    let mut running: Vec<(bool, FileFuture<'_>)> = Vec::new();
    loop {
        while next < plan.files.len() && !should_stop(cancel, &failed) {
            let (rel, size) = &plan.files[next];
            let big = *size >= BIG_FILE;
            let busy_with_big = running.iter().any(|(b, _)| *b);
            if busy_with_big || (big && !running.is_empty()) || running.len() >= SMALL_FILES_AT_ONCE {
                break;
            }
            running.push((big, Box::pin(context.copy(rel))));
            next += 1;
        }
        if running.is_empty() {
            break;
        }
        // Ждём любого из начатых. Брошенные по ошибке или отмене доводятся
        // сами: им нужно успеть убрать за собой недокопированный файл.
        let (index, result) = std::future::poll_fn(|cx| {
            for (i, (_, f)) in running.iter_mut().enumerate() {
                if let std::task::Poll::Ready(r) = f.as_mut().poll(cx) {
                    return std::task::Poll::Ready((i, r));
                }
            }
            std::task::Poll::Pending
        })
        .await;
        drop(running.swap_remove(index));
        match result {
            Ok(true) => copied += 1,
            Ok(false) => {}
            Err(e) => {
                first_error.get_or_insert(e);
                failed.store(true, Ordering::Relaxed);
            }
        }
    }
    // Очередь пуста, но она всё ещё держит ссылки на `top`, а он уходит в итог.
    drop(running);
    if let Some(error) = first_error {
        return Err(error);
    }
    if cancel.load(Ordering::Relaxed) {
        return Ok(Outcome::Cancelled { files: copied });
    }
    let transferred = progress.lock().unwrap_or_else(|e| e.into_inner()).0;
    Ok(Outcome::Done { files: copied, bytes: transferred, skipped: plan.others.len(), dest: top })
}

// ─────────────────────────────────────────────────────────────────────────
// Удаление папки с содержимым (#127)
// ─────────────────────────────────────────────────────────────────────────

/// Что лежит внутри папки — для подтверждения перед удалением.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TreeStat {
    /// Файлы, ссылки и прочие не-папки внутри, на любой глубине.
    pub files: usize,
    /// Папки внутри, без самой выбранной.
    pub dirs: usize,
    /// Суммарный размер обычных файлов. Ссылки не считаются: то, на что они
    /// указывают, не удаляется.
    pub bytes: u64,
}

impl TreeStat {
    pub fn is_empty(&self) -> bool {
        self.files == 0 && self.dirs == 0
    }
}

/// Посчитать содержимое `path`. У файла и у ссылки содержимого нет — нули.
pub async fn stat_tree(fs: &dyn TreeFs, path: &str) -> Result<TreeStat, TreeError> {
    match fs.kind_of(path).await {
        Ok(Some((NodeKind::Dir, _))) => {}
        Ok(Some(_)) => return Ok(TreeStat::default()),
        Ok(None) => return Err(TreeError { path: path.into(), message: "записи нет".into() }),
        Err(message) => return Err(TreeError { path: path.into(), message }),
    }
    let plan = scan(fs, path, &AtomicBool::new(false)).await?;
    Ok(TreeStat {
        files: plan.files.len() + plan.others.len(),
        dirs: plan.dirs.len(),
        bytes: plan.files.iter().map(|(_, s)| *s).sum(),
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoveOutcome {
    /// `removed` — сколько записей удалено, включая саму папку.
    Done { removed: usize },
    /// Остановлено по просьбе человека; удалённое до этого не вернуть.
    Cancelled { removed: usize },
}

/// Удаление остановилось на ошибке.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoveError {
    /// Полный путь записи, которую не удалось удалить.
    pub path: String,
    pub message: String,
    /// Сколько записей уже удалено до неё.
    pub removed: usize,
}

/// Удалить `root` со всем содержимым: сначала файлы и ссылки, потом папки от
/// самых глубоких к верхней, саму `root` — последней.
///
/// Если `root` — файл или ссылка (в том числе на папку), удаляется только эта
/// запись. На первой ошибке останавливается: продолжать после неё значило бы
/// удалить часть того, что человек, увидев ошибку, мог решить сохранить.
pub async fn remove_tree(
    fs: &dyn TreeFs,
    root: &str,
    cancel: &AtomicBool,
) -> Result<RemoveOutcome, RemoveError> {
    let fail = |path: &str, message: String, removed: usize| RemoveError {
        path: path.to_string(),
        message,
        removed,
    };
    match fs.kind_of(root).await {
        Ok(Some((NodeKind::Dir, _))) => {}
        Ok(Some(_)) => {
            fs.remove_file(root).await.map_err(|m| fail(root, m, 0))?;
            return Ok(RemoveOutcome::Done { removed: 1 });
        }
        Ok(None) => return Err(fail(root, "записи нет".into(), 0)),
        Err(m) => return Err(fail(root, m, 0)),
    }

    let plan = scan(fs, root, cancel)
        .await
        .map_err(|e| {
            let full = under(fs, root, &e.path).unwrap_or_else(|_| root.to_string());
            fail(&full, e.message, 0)
        })?;
    let mut removed = 0usize;
    if cancel.load(Ordering::Relaxed) {
        return Ok(RemoveOutcome::Cancelled { removed });
    }

    let leaves = plan.files.iter().map(|(rel, _)| rel).chain(plan.others.iter());
    for rel in leaves {
        if cancel.load(Ordering::Relaxed) {
            return Ok(RemoveOutcome::Cancelled { removed });
        }
        let path = under(fs, root, rel).map_err(|m| fail(rel, m, removed))?;
        fs.remove_file(&path).await.map_err(|m| fail(&path, m, removed))?;
        removed += 1;
    }
    // `plan.dirs` — родители раньше детей, значит с конца — дети раньше родителей.
    for rel in plan.dirs.iter().rev() {
        if cancel.load(Ordering::Relaxed) {
            return Ok(RemoveOutcome::Cancelled { removed });
        }
        let path = under(fs, root, rel).map_err(|m| fail(rel, m, removed))?;
        fs.remove_dir(&path).await.map_err(|m| fail(&path, m, removed))?;
        removed += 1;
    }
    if cancel.load(Ordering::Relaxed) {
        return Ok(RemoveOutcome::Cancelled { removed });
    }
    fs.remove_dir(root).await.map_err(|m| fail(root, m, removed))?;
    removed += 1;
    Ok(RemoveOutcome::Done { removed })
}

// ─────────────────────────────────────────────────────────────────────────
// Стороны
// ─────────────────────────────────────────────────────────────────────────

/// Компьютер.
pub struct LocalTree;

#[async_trait]
impl TreeFs for LocalTree {
    fn is_computer(&self) -> bool {
        true
    }

    fn join(&self, dir: &str, name: &str) -> String {
        std::path::Path::new(dir).join(name).to_string_lossy().to_string()
    }

    async fn kind_of(&self, path: &str) -> Result<Option<(NodeKind, u64)>, String> {
        match tokio::fs::symlink_metadata(path).await {
            Ok(m) if m.is_dir() => Ok(Some((NodeKind::Dir, 0))),
            Ok(m) if m.is_file() => Ok(Some((NodeKind::File, m.len()))),
            Ok(_) => Ok(Some((NodeKind::Other, 0))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }

    async fn list(&self, dir: &str) -> Result<Vec<Node>, String> {
        let mut read = tokio::fs::read_dir(dir).await.map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        while let Some(item) = read.next_entry().await.map_err(|e| e.to_string())? {
            // symlink_metadata: ссылка остаётся ссылкой и в дерево не входит.
            let Ok(meta) = tokio::fs::symlink_metadata(item.path()).await else { continue };
            let kind = if meta.is_dir() {
                NodeKind::Dir
            } else if meta.is_file() {
                NodeKind::File
            } else {
                NodeKind::Other
            };
            out.push(Node {
                name: item.file_name().to_string_lossy().to_string(),
                kind,
                size: if kind == NodeKind::File { meta.len() } else { 0 },
            });
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }

    async fn mkdir(&self, path: &str) -> Result<(), String> {
        tokio::fs::create_dir(path).await.map_err(|e| e.to_string())
    }

    async fn open_read(&self, path: &str) -> Result<Box<dyn AsyncRead + Unpin + Send>, String> {
        let f = tokio::fs::File::open(path).await.map_err(|e| e.to_string())?;
        Ok(Box::new(f))
    }

    async fn create_write(&self, path: &str) -> Result<Box<dyn AsyncWrite + Unpin + Send>, String> {
        // `create_new`: если файл вдруг появился между проверкой имени и
        // записью, лучше отказ, чем затирание.
        let f = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .await
            .map_err(|e| e.to_string())?;
        Ok(Box::new(f))
    }

    async fn remove_file(&self, path: &str) -> Result<(), String> {
        let result = tokio::fs::remove_file(path).await;
        // На Windows ссылка на папку удаляется как папка; цель при этом цела.
        #[cfg(windows)]
        if result.is_err() {
            if let Ok(meta) = tokio::fs::symlink_metadata(path).await {
                if meta.is_symlink() {
                    return tokio::fs::remove_dir(path).await.map_err(|e| e.to_string());
                }
            }
        }
        result.map_err(|e| e.to_string())
    }

    async fn remove_dir(&self, path: &str) -> Result<(), String> {
        tokio::fs::remove_dir(path).await.map_err(|e| e.to_string())
    }

    async fn replace_with(&self, tmp: &str, target: &str) -> Result<(), String> {
        // `rename` поверх существующего файла заменяет его одним шагом и на
        // unix, и на Windows (MoveFileEx с заменой).
        tokio::fs::rename(tmp, target).await.map_err(|e| e.to_string())
    }

    fn mark_downloaded(&self, path: &str) {
        crate::download_mark::mark_downloaded(std::path::Path::new(path));
    }
}

/// Сервер по SFTP.
pub struct RemoteTree(pub std::sync::Arc<russh_sftp::client::SftpSession>);

#[async_trait]
impl TreeFs for RemoteTree {
    fn join(&self, dir: &str, name: &str) -> String {
        crate::sftp::join_path(dir, name)
    }

    fn is_remote(&self) -> bool {
        true
    }

    async fn kind_of(&self, path: &str) -> Result<Option<(NodeKind, u64)>, String> {
        use russh_sftp::client::error::Error as SftpError;
        use russh_sftp::protocol::{FileType, StatusCode};
        match self.0.symlink_metadata(path.to_string()).await {
            Ok(meta) => {
                let kind = match meta.file_type() {
                    FileType::Dir => NodeKind::Dir,
                    FileType::File => NodeKind::File,
                    _ => NodeKind::Other,
                };
                Ok(Some((kind, meta.size.unwrap_or(0))))
            }
            Err(SftpError::Status(s)) if s.status_code == StatusCode::NoSuchFile => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }

    async fn list(&self, dir: &str) -> Result<Vec<Node>, String> {
        use russh_sftp::protocol::FileType;
        let entries = self.0.read_dir(dir.to_string()).await.map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for e in entries {
            let name = e.file_name();
            if name == "." || name == ".." {
                continue;
            }
            // Сервер выбирает имена сам: с `/`, пустое или с нулевым байтом
            // вывело бы запись за пределы папки. Отказ целиком, не пропуск.
            if name_is_unsafe(&name) {
                return Err(UNSAFE_NAME.to_string());
            }
            let meta = e.metadata();
            let kind = match meta.file_type() {
                FileType::Dir => NodeKind::Dir,
                FileType::File => NodeKind::File,
                _ => NodeKind::Other,
            };
            out.push(Node { name, kind, size: meta.size.unwrap_or(0) });
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }

    async fn mkdir(&self, path: &str) -> Result<(), String> {
        self.0.create_dir(path.to_string()).await.map_err(|e| e.to_string())
    }

    async fn open_read(&self, path: &str) -> Result<Box<dyn AsyncRead + Unpin + Send>, String> {
        let f = crate::sftp::fast_read::open(&self.0, path).await?;
        Ok(Box::new(f))
    }

    async fn create_write(&self, path: &str) -> Result<Box<dyn AsyncWrite + Unpin + Send>, String> {
        // Только новый файл, как и на компьютере: если он появился между
        // проверкой имени и записью, лучше отказ, чем затирание.
        use russh_sftp::protocol::OpenFlags;
        let flags = OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE;
        let f = self
            .0
            .open_with_flags(path.to_string(), flags)
            .await
            .map_err(|e| e.to_string())?;
        Ok(Box::new(f))
    }

    async fn remove_file(&self, path: &str) -> Result<(), String> {
        // SSH_FXP_REMOVE удаляет саму ссылку, по ней не проходит.
        self.0.remove_file(path.to_string()).await.map_err(|e| e.to_string())
    }

    async fn remove_dir(&self, path: &str) -> Result<(), String> {
        self.0.remove_dir(path.to_string()).await.map_err(|e| e.to_string())
    }

    async fn replace_with(&self, tmp: &str, target: &str) -> Result<(), String> {
        // SFTP v3 не переименовывает поверх существующего файла. Поэтому
        // прежний сначала отходит в сторону, новый встаёт на его место, и
        // только потом прежний удаляется. Не встал — прежний возвращается.
        let aside = format!("{target}.darwaza-old");
        if self.0.try_exists(aside.clone()).await.unwrap_or(false) {
            self.0
                .remove_file(aside.clone())
                .await
                .map_err(|e| format!("{aside}: {e}"))?;
        }
        self.0
            .rename(target.to_string(), aside.clone())
            .await
            .map_err(|e| format!("не удалось отложить прежний файл: {e}"))?;
        if let Err(e) = self.0.rename(tmp.to_string(), target.to_string()).await {
            return match self.0.rename(aside.clone(), target.to_string()).await {
                Ok(()) => Err(format!("не удалось поставить новый файл, прежний на месте: {e}")),
                Err(_) => Err(format!(
                    "не удалось поставить новый файл, и прежний НЕ вернулся — он лежит в {aside}: {e}"
                )),
            };
        }
        if let Err(e) = self.0.remove_file(aside.clone()).await {
            tracing::warn!(target: "transfers", "прежний файл остался рядом, {aside}: {e}");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("darwaza-tree-{}-{name}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sample_tree(root: &Path) {
        std::fs::create_dir_all(root.join("a/b")).unwrap();
        std::fs::create_dir_all(root.join("empty")).unwrap();
        std::fs::write(root.join("top.txt"), vec![1u8; 100]).unwrap();
        std::fs::write(root.join("a/one.bin"), vec![2u8; 70_000]).unwrap();
        std::fs::write(root.join("a/b/two.txt"), "два").unwrap();
    }

    async fn run(
        src: &Path,
        name: &str,
        dst_dir: &Path,
        cancel: &AtomicBool,
    ) -> (Result<Outcome, TreeError>, Vec<Progress>) {
        let mut seen = Vec::new();
        let mut cb = |p: Progress| seen.push(p);
        let result = copy_tree(
            &LocalTree,
            &src.join(name).to_string_lossy(),
            name,
            src.join(name).is_dir(),
            &LocalTree,
            &dst_dir.to_string_lossy(),
            OnConflict::Rename,
            cancel,
            &mut cb,
        )
        .await;
        (result, seen)
    }

    #[tokio::test]
    async fn a_folder_is_copied_whole_with_structure_and_empty_dirs() {
        let src = scratch("whole-src");
        let dst = scratch("whole-dst");
        sample_tree(&src.join("proj"));

        let (result, progress) = run(&src, "proj", &dst, &AtomicBool::new(false)).await;
        let Outcome::Done { files, bytes, .. } = result.unwrap() else { panic!("не Done") };
        assert_eq!(files, 3);
        assert_eq!(bytes, 100 + 70_000 + "два".len() as u64);
        assert_eq!(std::fs::read(dst.join("proj/a/one.bin")).unwrap(), vec![2u8; 70_000]);
        assert_eq!(std::fs::read_to_string(dst.join("proj/a/b/two.txt")).unwrap(), "два");
        assert!(dst.join("proj/empty").is_dir(), "пустая папка тоже переезжает");

        // Прогресс идёт по общему размеру дерева и доходит до него.
        let last = progress.last().unwrap();
        assert_eq!(last.total, Some(bytes));
        assert_eq!(last.transferred, bytes);
        assert!(progress.windows(2).all(|w| w[0].transferred <= w[1].transferred));
    }

    #[tokio::test]
    async fn nothing_is_overwritten_the_copy_gets_a_free_name() {
        let src = scratch("name-src");
        let dst = scratch("name-dst");
        sample_tree(&src.join("proj"));
        std::fs::create_dir_all(dst.join("proj")).unwrap();
        std::fs::write(dst.join("proj/top.txt"), "чужое").unwrap();

        let (result, _) = run(&src, "proj", &dst, &AtomicBool::new(false)).await;
        assert!(matches!(result.unwrap(), Outcome::Done { .. }));
        assert_eq!(std::fs::read_to_string(dst.join("proj/top.txt")).unwrap(), "чужое");
        assert!(dst.join("proj (2)/top.txt").exists());

        // Одиночный файл: номер перед расширением.
        std::fs::write(src.join("r.txt"), "новое").unwrap();
        std::fs::write(dst.join("r.txt"), "старое").unwrap();
        let (result, _) = run(&src, "r.txt", &dst, &AtomicBool::new(false)).await;
        assert!(matches!(result.unwrap(), Outcome::Done { .. }));
        assert_eq!(std::fs::read_to_string(dst.join("r.txt")).unwrap(), "старое");
        assert_eq!(std::fs::read_to_string(dst.join("r (2).txt")).unwrap(), "новое");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn symlinks_are_neither_followed_nor_copied() {
        let src = scratch("link-src");
        let dst = scratch("link-dst");
        sample_tree(&src.join("proj"));
        // Ссылка на каталог ВНЕ выбранной папки: пойти по ней значило бы
        // выйти за пределы того, что человек выбрал.
        let outside = scratch("link-outside");
        std::fs::write(outside.join("secret.txt"), "не должно уехать").unwrap();
        std::os::unix::fs::symlink(&outside, src.join("proj/escape")).unwrap();

        let (result, _) = run(&src, "proj", &dst, &AtomicBool::new(false)).await;
        let Outcome::Done { skipped, files, .. } = result.unwrap() else { panic!() };
        assert_eq!(skipped, 1);
        assert_eq!(files, 3);
        assert!(!dst.join("proj/escape").exists());
        assert!(!dst.join("proj/escape/secret.txt").exists());
    }

    #[tokio::test]
    async fn cancelling_removes_the_half_written_file_and_keeps_finished_ones() {
        let src = scratch("cancel-src");
        let dst = scratch("cancel-dst");
        sample_tree(&src.join("proj"));
        let cancel = AtomicBool::new(false);

        // Отмена приходит, как только набрался первый же файл.
        let mut cb = |p: Progress| {
            if p.transferred >= 100 {
                cancel.store(true, Ordering::Relaxed);
            }
        };
        let result = copy_tree(
            &LocalTree,
            &src.join("proj").to_string_lossy(),
            "proj",
            true,
            &LocalTree,
            &dst.to_string_lossy(),
            OnConflict::Rename,
            &cancel,
            &mut cb,
        )
        .await;
        assert!(matches!(result.unwrap(), Outcome::Cancelled { .. }));

        // На месте нет файлов, которые выглядят целыми, но обрезаны: каждый
        // лежащий файл совпадает с источником полностью.
        for rel in ["top.txt", "a/one.bin", "a/b/two.txt"] {
            let copy = dst.join("proj").join(rel);
            if copy.exists() {
                assert_eq!(
                    std::fs::read(&copy).unwrap(),
                    std::fs::read(src.join("proj").join(rel)).unwrap(),
                    "{rel} лежит недокопированным"
                );
            }
        }
    }

    /// Небольшие файлы копируются по несколько сразу, большой — в одиночку
    /// (#265). Сторона считает, сколько записей открыто одновременно.
    #[tokio::test]
    async fn small_files_are_copied_side_by_side_and_big_ones_alone() {
        use std::sync::atomic::AtomicUsize;
        use std::sync::Arc;

        #[derive(Default)]
        struct Counters {
            open: AtomicUsize,
            max: AtomicUsize,
            max_with_big: AtomicUsize,
        }
        struct Slow(Arc<Counters>);
        struct Open(Arc<Counters>);
        impl Drop for Open {
            fn drop(&mut self) {
                self.0.open.fetch_sub(1, Ordering::SeqCst);
            }
        }
        #[async_trait]
        impl TreeFs for Slow {
            fn join(&self, d: &str, n: &str) -> String { LocalTree.join(d, n) }
            async fn kind_of(&self, p: &str) -> Result<Option<(NodeKind, u64)>, String> { LocalTree.kind_of(p).await }
            async fn list(&self, d: &str) -> Result<Vec<Node>, String> { LocalTree.list(d).await }
            async fn mkdir(&self, p: &str) -> Result<(), String> { LocalTree.mkdir(p).await }
            async fn open_read(&self, p: &str) -> Result<Box<dyn AsyncRead + Unpin + Send>, String> {
                let now = self.0.open.fetch_add(1, Ordering::SeqCst) + 1;
                let _guard = Open(self.0.clone());
                self.0.max.fetch_max(now, Ordering::SeqCst);
                if p.ends_with("big.bin") {
                    self.0.max_with_big.fetch_max(now, Ordering::SeqCst);
                }
                tokio::time::sleep(std::time::Duration::from_millis(30)).await;
                LocalTree.open_read(p).await
            }
            async fn create_write(&self, p: &str) -> Result<Box<dyn AsyncWrite + Unpin + Send>, String> { LocalTree.create_write(p).await }
            async fn remove_file(&self, p: &str) -> Result<(), String> { LocalTree.remove_file(p).await }
            async fn remove_dir(&self, p: &str) -> Result<(), String> { LocalTree.remove_dir(p).await }
            async fn replace_with(&self, t: &str, p: &str) -> Result<(), String> { LocalTree.replace_with(t, p).await }
        }

        let src = scratch("par-src");
        let dst = scratch("par-dst");
        std::fs::create_dir_all(src.join("many")).unwrap();
        for i in 0..12 {
            std::fs::write(src.join(format!("many/f{i:02}.txt")), format!("файл {i}")).unwrap();
        }
        std::fs::write(src.join("many/big.bin"), vec![7u8; BIG_FILE as usize + 1]).unwrap();

        let counters = Arc::new(Counters::default());
        let side = Slow(counters.clone());
        let mut last = 0u64;
        let mut cb = |p: Progress| {
            assert!(p.transferred >= last, "прогресс пошёл назад");
            last = p.transferred;
        };
        let result = copy_tree(
            &side,
            &src.join("many").to_string_lossy(),
            "many",
            true,
            &LocalTree,
            &dst.to_string_lossy(),
            OnConflict::Rename,
            &AtomicBool::new(false),
            &mut cb,
        )
        .await
        .unwrap();
        match result {
            Outcome::Done { files, bytes, .. } => {
                assert_eq!(files, 13);
                assert_eq!(bytes, last, "итог совпадает с последним отчётом");
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(counters.max.load(Ordering::SeqCst), SMALL_FILES_AT_ONCE);
        assert_eq!(counters.max_with_big.load(Ordering::SeqCst), 1, "большой не в одиночку");
        for i in 0..12 {
            assert_eq!(
                std::fs::read_to_string(dst.join(format!("many/f{i:02}.txt"))).unwrap(),
                format!("файл {i}")
            );
        }
    }

    #[tokio::test]
    async fn the_error_names_the_file_where_it_stopped() {
        let src = scratch("err-src");
        sample_tree(&src.join("proj"));
        struct Broken;
        #[async_trait]
        impl TreeFs for Broken {
            fn join(&self, d: &str, n: &str) -> String { LocalTree.join(d, n) }
            async fn kind_of(&self, p: &str) -> Result<Option<(NodeKind, u64)>, String> { LocalTree.kind_of(p).await }
            async fn list(&self, d: &str) -> Result<Vec<Node>, String> { LocalTree.list(d).await }
            async fn mkdir(&self, p: &str) -> Result<(), String> { LocalTree.mkdir(p).await }
            async fn open_read(&self, p: &str) -> Result<Box<dyn AsyncRead + Unpin + Send>, String> {
                if p.ends_with("two.txt") { Err("доступ запрещён".into()) } else { LocalTree.open_read(p).await }
            }
            async fn create_write(&self, p: &str) -> Result<Box<dyn AsyncWrite + Unpin + Send>, String> { LocalTree.create_write(p).await }
            async fn remove_file(&self, p: &str) -> Result<(), String> { LocalTree.remove_file(p).await }
            async fn remove_dir(&self, p: &str) -> Result<(), String> { LocalTree.remove_dir(p).await }
            async fn replace_with(&self, t: &str, p: &str) -> Result<(), String> { LocalTree.replace_with(t, p).await }
        }
        let dst2 = scratch("err-dst2");
        let mut cb = |_p: Progress| {};
        let err = copy_tree(
            &Broken,
            &src.join("proj").to_string_lossy(),
            "proj",
            true,
            &LocalTree,
            &dst2.to_string_lossy(),
            OnConflict::Rename,
            &AtomicBool::new(false),
            &mut cb,
        )
        .await
        .unwrap_err();
        assert_eq!(err.path, "a/b/two.txt");
        assert!(err.message.contains("доступ запрещён"));
        // Файл, на котором остановились, не остался пустым огрызком.
        assert!(!dst2.join("proj/a/b/two.txt").exists());
    }

    #[tokio::test]
    async fn a_dir_that_is_too_deep_is_refused() {
        let src = scratch("deep-src");
        let dst = scratch("deep-dst");
        let mut deep = src.join("d");
        for _ in 0..70 {
            deep = deep.join("x");
        }
        std::fs::create_dir_all(&deep).unwrap();
        let (result, _) = run(&src, "d", &dst, &AtomicBool::new(false)).await;
        assert!(result.unwrap_err().message.contains("вложенность"));
    }

    /// Имя было свободно при проверке, а к записи его заняла соседняя
    /// передача: копия отказывается, но чужой файл не удаляет.
    #[tokio::test]
    async fn a_file_that_appeared_meanwhile_is_neither_overwritten_nor_removed() {
        struct Taken;
        #[async_trait]
        impl TreeFs for Taken {
            fn join(&self, d: &str, n: &str) -> String { LocalTree.join(d, n) }
            // «Свободно» — то, что видела бы проверка до появления файла.
            async fn kind_of(&self, _: &str) -> Result<Option<(NodeKind, u64)>, String> { Ok(None) }
            async fn list(&self, d: &str) -> Result<Vec<Node>, String> { LocalTree.list(d).await }
            async fn mkdir(&self, p: &str) -> Result<(), String> { LocalTree.mkdir(p).await }
            async fn open_read(&self, p: &str) -> Result<Box<dyn AsyncRead + Unpin + Send>, String> { LocalTree.open_read(p).await }
            async fn create_write(&self, p: &str) -> Result<Box<dyn AsyncWrite + Unpin + Send>, String> { LocalTree.create_write(p).await }
            async fn remove_file(&self, p: &str) -> Result<(), String> { LocalTree.remove_file(p).await }
            async fn remove_dir(&self, p: &str) -> Result<(), String> { LocalTree.remove_dir(p).await }
            async fn replace_with(&self, t: &str, p: &str) -> Result<(), String> { LocalTree.replace_with(t, p).await }
        }
        let src = scratch("taken-src");
        let dst = scratch("taken-dst");
        std::fs::write(src.join("app.conf"), "мой").unwrap();
        std::fs::write(dst.join("app.conf"), "соседний").unwrap();
        let mut cb = |_p: Progress| {};
        let result = copy_tree(
            &LocalTree,
            &src.join("app.conf").to_string_lossy(),
            "app.conf",
            false,
            &Taken,
            &dst.to_string_lossy(),
            OnConflict::Rename,
            &AtomicBool::new(false),
            &mut cb,
        )
        .await;
        assert!(result.is_err());
        assert_eq!(std::fs::read_to_string(dst.join("app.conf")).unwrap(), "соседний");
    }

    async fn replace(src: &Path, name: &str, dst_dir: &Path) -> Result<Outcome, TreeError> {
        let mut cb = |_p: Progress| {};
        copy_tree(
            &LocalTree,
            &src.join(name).to_string_lossy(),
            name,
            src.join(name).is_dir(),
            &LocalTree,
            &dst_dir.to_string_lossy(),
            OnConflict::Replace,
            &AtomicBool::new(false),
            &mut cb,
        )
        .await
    }

    /// Временных `.darwaza-part` после передачи остаться не должно.
    fn no_temp_files(dir: &Path) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            assert!(!name.ends_with(".darwaza-part"), "остался временный {name}");
            if entry.path().is_dir() {
                no_temp_files(&entry.path());
            }
        }
    }

    #[tokio::test]
    async fn replace_puts_the_new_file_in_place_of_the_old_one() {
        let src = scratch("repl-src");
        let dst = scratch("repl-dst");
        std::fs::write(src.join("app.conf"), "новый").unwrap();
        std::fs::write(dst.join("app.conf"), "старый, длиннее нового").unwrap();

        let Outcome::Done { dest, .. } = replace(&src, "app.conf", &dst).await.unwrap() else {
            panic!("не Done")
        };
        assert_eq!(dest, dst.join("app.conf").to_string_lossy());
        assert_eq!(std::fs::read_to_string(dst.join("app.conf")).unwrap(), "новый");
        assert!(!dst.join("app (2).conf").exists(), "заменить — не класть рядом");
        no_temp_files(&dst);
    }

    #[tokio::test]
    async fn replace_merges_a_folder_and_keeps_what_only_the_target_has() {
        let src = scratch("merge-src");
        let dst = scratch("merge-dst");
        sample_tree(&src.join("proj"));
        std::fs::create_dir_all(dst.join("proj/a")).unwrap();
        std::fs::write(dst.join("proj/a/one.bin"), "старое").unwrap();
        std::fs::write(dst.join("proj/a/mine.txt"), "только здесь").unwrap();

        replace(&src, "proj", &dst).await.unwrap();

        assert_eq!(std::fs::read(dst.join("proj/a/one.bin")).unwrap(), vec![2u8; 70_000]);
        assert_eq!(std::fs::read_to_string(dst.join("proj/a/mine.txt")).unwrap(), "только здесь");
        assert_eq!(std::fs::read_to_string(dst.join("proj/a/b/two.txt")).unwrap(), "два");
        assert!(!dst.join("proj (2)").exists());
        no_temp_files(&dst);
    }

    #[tokio::test]
    async fn replace_refuses_to_put_a_folder_over_a_file() {
        let src = scratch("kind-src");
        let dst = scratch("kind-dst");
        sample_tree(&src.join("proj"));
        std::fs::write(dst.join("proj"), "это файл").unwrap();

        let err = replace(&src, "proj", &dst).await.unwrap_err();
        assert!(err.message.contains("файл с тем же именем"));
        assert_eq!(std::fs::read_to_string(dst.join("proj")).unwrap(), "это файл");
    }

    #[tokio::test]
    async fn a_failed_replace_leaves_the_old_file_untouched() {
        let src = scratch("fail-src");
        let dst = scratch("fail-dst");
        std::fs::write(src.join("app.conf"), "новый").unwrap();
        std::fs::write(dst.join("app.conf"), "старый").unwrap();
        struct BrokenRead;
        #[async_trait]
        impl TreeFs for BrokenRead {
            fn join(&self, d: &str, n: &str) -> String { LocalTree.join(d, n) }
            async fn kind_of(&self, p: &str) -> Result<Option<(NodeKind, u64)>, String> { LocalTree.kind_of(p).await }
            async fn list(&self, d: &str) -> Result<Vec<Node>, String> { LocalTree.list(d).await }
            async fn mkdir(&self, p: &str) -> Result<(), String> { LocalTree.mkdir(p).await }
            async fn open_read(&self, _p: &str) -> Result<Box<dyn AsyncRead + Unpin + Send>, String> {
                Err("связь оборвалась".into())
            }
            async fn create_write(&self, p: &str) -> Result<Box<dyn AsyncWrite + Unpin + Send>, String> { LocalTree.create_write(p).await }
            async fn remove_file(&self, p: &str) -> Result<(), String> { LocalTree.remove_file(p).await }
            async fn remove_dir(&self, p: &str) -> Result<(), String> { LocalTree.remove_dir(p).await }
            async fn replace_with(&self, t: &str, p: &str) -> Result<(), String> { LocalTree.replace_with(t, p).await }
        }
        let mut cb = |_p: Progress| {};
        let err = copy_tree(
            &BrokenRead,
            &src.join("app.conf").to_string_lossy(),
            "app.conf",
            false,
            &LocalTree,
            &dst.to_string_lossy(),
            OnConflict::Replace,
            &AtomicBool::new(false),
            &mut cb,
        )
        .await;
        // kind_of источника проходит, ломается чтение — прежний файл цел.
        assert!(err.is_err());
        assert_eq!(std::fs::read_to_string(dst.join("app.conf")).unwrap(), "старый");
        no_temp_files(&dst);
    }

    // ── Удаление (#127) ──────────────────────────────────────────────────

    /// Сторона, которая записывает каждое удаление и может сломаться или
    /// попросить отмену на заданном шаге.
    struct Recording {
        log: std::sync::Mutex<Vec<String>>,
        fail_on: Option<&'static str>,
        cancel_after: Option<(usize, std::sync::Arc<AtomicBool>)>,
    }

    impl Recording {
        fn new() -> Self {
            Self { log: std::sync::Mutex::new(Vec::new()), fail_on: None, cancel_after: None }
        }
        fn note(&self, p: &str) -> Result<(), String> {
            if self.fail_on.is_some_and(|f| p.ends_with(f)) {
                return Err("доступ запрещён".into());
            }
            let mut log = self.log.lock().unwrap();
            log.push(p.to_string());
            if let Some((n, flag)) = &self.cancel_after {
                if log.len() >= *n {
                    flag.store(true, Ordering::Relaxed);
                }
            }
            Ok(())
        }
    }

    #[async_trait]
    impl TreeFs for Recording {
        fn join(&self, d: &str, n: &str) -> String { LocalTree.join(d, n) }
        async fn kind_of(&self, p: &str) -> Result<Option<(NodeKind, u64)>, String> { LocalTree.kind_of(p).await }
        async fn list(&self, d: &str) -> Result<Vec<Node>, String> { LocalTree.list(d).await }
        async fn mkdir(&self, p: &str) -> Result<(), String> { LocalTree.mkdir(p).await }
        async fn open_read(&self, p: &str) -> Result<Box<dyn AsyncRead + Unpin + Send>, String> { LocalTree.open_read(p).await }
        async fn create_write(&self, p: &str) -> Result<Box<dyn AsyncWrite + Unpin + Send>, String> { LocalTree.create_write(p).await }
        async fn remove_file(&self, p: &str) -> Result<(), String> {
            self.note(p)?;
            LocalTree.remove_file(p).await
        }
        async fn remove_dir(&self, p: &str) -> Result<(), String> {
            self.note(p)?;
            LocalTree.remove_dir(p).await
        }
        async fn replace_with(&self, t: &str, p: &str) -> Result<(), String> { LocalTree.replace_with(t, p).await }
    }

    /// Локальная сторона, которая выдаёт себя за сервер.
    struct PretendRemote;

    #[async_trait]
    impl TreeFs for PretendRemote {
        fn join(&self, d: &str, n: &str) -> String { LocalTree.join(d, n) }
        async fn kind_of(&self, p: &str) -> Result<Option<(NodeKind, u64)>, String> { LocalTree.kind_of(p).await }
        async fn list(&self, d: &str) -> Result<Vec<Node>, String> { LocalTree.list(d).await }
        async fn mkdir(&self, p: &str) -> Result<(), String> { LocalTree.mkdir(p).await }
        async fn open_read(&self, p: &str) -> Result<Box<dyn AsyncRead + Unpin + Send>, String> { LocalTree.open_read(p).await }
        async fn create_write(&self, p: &str) -> Result<Box<dyn AsyncWrite + Unpin + Send>, String> { LocalTree.create_write(p).await }
        async fn remove_file(&self, p: &str) -> Result<(), String> { LocalTree.remove_file(p).await }
        async fn remove_dir(&self, p: &str) -> Result<(), String> { LocalTree.remove_dir(p).await }
        async fn replace_with(&self, t: &str, p: &str) -> Result<(), String> { LocalTree.replace_with(t, p).await }
        fn is_remote(&self) -> bool { true }
    }

    /// Приёмник, который записывает, какие файлы ему велели пометить.
    struct Marking(std::sync::Mutex<Vec<String>>);

    #[async_trait]
    impl TreeFs for Marking {
        fn join(&self, d: &str, n: &str) -> String { LocalTree.join(d, n) }
        async fn kind_of(&self, p: &str) -> Result<Option<(NodeKind, u64)>, String> { LocalTree.kind_of(p).await }
        async fn list(&self, d: &str) -> Result<Vec<Node>, String> { LocalTree.list(d).await }
        async fn mkdir(&self, p: &str) -> Result<(), String> { LocalTree.mkdir(p).await }
        async fn open_read(&self, p: &str) -> Result<Box<dyn AsyncRead + Unpin + Send>, String> { LocalTree.open_read(p).await }
        async fn create_write(&self, p: &str) -> Result<Box<dyn AsyncWrite + Unpin + Send>, String> { LocalTree.create_write(p).await }
        async fn remove_file(&self, p: &str) -> Result<(), String> { LocalTree.remove_file(p).await }
        async fn remove_dir(&self, p: &str) -> Result<(), String> { LocalTree.remove_dir(p).await }
        async fn replace_with(&self, t: &str, p: &str) -> Result<(), String> { LocalTree.replace_with(t, p).await }
        fn mark_downloaded(&self, path: &str) {
            self.0.lock().unwrap().push(path.to_string());
        }
    }

    async fn copy_into(src: &dyn TreeFs, from: &Path, dst: &dyn TreeFs, to: &Path) {
        let mut cb = |_: Progress| {};
        copy_tree(
            src,
            &from.to_string_lossy(),
            "proj",
            true,
            dst,
            &to.to_string_lossy(),
            OnConflict::Rename,
            &AtomicBool::new(false),
            &mut cb,
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn files_from_a_server_are_marked_and_local_copies_are_not() {
        let src = scratch("mark-src");
        sample_tree(&src.join("proj"));

        let from_server = scratch("mark-dst-remote");
        let marking = Marking(std::sync::Mutex::new(Vec::new()));
        copy_into(&PretendRemote, &src.join("proj"), &marking, &from_server).await;
        let mut marked = marking.0.lock().unwrap().clone();
        marked.sort();
        assert_eq!(marked.len(), 3, "метка на каждом из трёх файлов: {marked:?}");
        assert!(marked.iter().all(|p| p.starts_with(&*from_server.to_string_lossy())));
        assert!(marked.iter().any(|p| p.ends_with("two.txt")));

        let from_disk = scratch("mark-dst-local");
        let quiet = Marking(std::sync::Mutex::new(Vec::new()));
        copy_into(&LocalTree, &src.join("proj"), &quiet, &from_disk).await;
        assert!(quiet.0.lock().unwrap().is_empty(), "с локального диска метка не нужна");
    }

    #[tokio::test]
    async fn stat_counts_files_dirs_and_bytes_inside() {
        let root = scratch("stat");
        sample_tree(&root.join("proj"));
        let stat = stat_tree(&LocalTree, &root.join("proj").to_string_lossy()).await.unwrap();
        assert_eq!(stat, TreeStat { files: 3, dirs: 3, bytes: 100 + 70_000 + "два".len() as u64 });

        std::fs::create_dir(root.join("hollow")).unwrap();
        let empty = stat_tree(&LocalTree, &root.join("hollow").to_string_lossy()).await.unwrap();
        assert!(empty.is_empty(), "пустая папка — как раньше, без подсчёта");
        let file = stat_tree(&LocalTree, &root.join("proj/top.txt").to_string_lossy()).await.unwrap();
        assert!(file.is_empty());
    }

    #[tokio::test]
    async fn remove_goes_bottom_up_and_the_folder_itself_is_last() {
        let root = scratch("rm-order");
        let proj = root.join("proj");
        sample_tree(&proj);
        let fs = Recording::new();

        let outcome = remove_tree(&fs, &proj.to_string_lossy(), &AtomicBool::new(false)).await.unwrap();
        // 3 файла + папки a, a/b, empty + сама proj.
        assert_eq!(outcome, RemoveOutcome::Done { removed: 7 });
        assert!(!proj.exists());

        let log = fs.log.lock().unwrap().clone();
        assert_eq!(log.last().unwrap(), &proj.to_string_lossy().to_string());
        // Никакая запись не удаляется раньше того, что лежит внутри неё.
        for (i, path) in log.iter().enumerate() {
            let prefix = format!("{path}/");
            assert!(
                log[i + 1..].iter().all(|later| !later.starts_with(&prefix)),
                "{path} удалена раньше своего содержимого: {log:?}"
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn remove_deletes_the_link_and_never_what_it_points_to() {
        let root = scratch("rm-link");
        let proj = root.join("proj");
        sample_tree(&proj);
        let outside = scratch("rm-link-outside");
        std::fs::write(outside.join("keep.txt"), "чужое").unwrap();
        std::os::unix::fs::symlink(&outside, proj.join("escape")).unwrap();
        std::os::unix::fs::symlink(outside.join("keep.txt"), proj.join("file-link")).unwrap();

        // В подсчёте ссылки — по записи, без содержимого цели.
        let stat = stat_tree(&LocalTree, &proj.to_string_lossy()).await.unwrap();
        assert_eq!(stat.files, 5);
        assert_eq!(stat.dirs, 3);

        let outcome = remove_tree(&LocalTree, &proj.to_string_lossy(), &AtomicBool::new(false)).await.unwrap();
        assert_eq!(outcome, RemoveOutcome::Done { removed: 9 });
        assert!(!proj.exists());
        assert_eq!(std::fs::read_to_string(outside.join("keep.txt")).unwrap(), "чужое");

        // Выбрана сама ссылка на папку: уходит только ссылка.
        let link = root.join("link-to-dir");
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        let stat = stat_tree(&LocalTree, &link.to_string_lossy()).await.unwrap();
        assert!(stat.is_empty(), "внутрь ссылки не заглядываем");
        let outcome = remove_tree(&LocalTree, &link.to_string_lossy(), &AtomicBool::new(false)).await.unwrap();
        assert_eq!(outcome, RemoveOutcome::Done { removed: 1 });
        assert!(std::fs::symlink_metadata(&link).is_err());
        assert!(outside.join("keep.txt").exists());
    }

    #[tokio::test]
    async fn remove_stops_on_the_first_error_and_says_how_much_is_gone() {
        let root = scratch("rm-err");
        let proj = root.join("proj");
        sample_tree(&proj);
        let mut fs = Recording::new();
        fs.fail_on = Some("two.txt");

        let err = remove_tree(&fs, &proj.to_string_lossy(), &AtomicBool::new(false)).await.unwrap_err();
        assert!(err.path.ends_with("a/b/two.txt"), "{}", err.path);
        assert!(err.message.contains("доступ запрещён"));
        assert_eq!(err.removed, 2, "top.txt и a/one.bin уже удалены");
        // Дальше не пошли: папки и сам файл на месте.
        assert!(proj.join("a/b/two.txt").exists());
        assert!(proj.join("empty").is_dir());
    }

    #[tokio::test]
    async fn cancel_stops_removal_between_entries() {
        let root = scratch("rm-cancel");
        let proj = root.join("proj");
        sample_tree(&proj);

        // Отмена до начала: не удаляется ничего.
        let cancel = AtomicBool::new(true);
        let outcome = remove_tree(&LocalTree, &proj.to_string_lossy(), &cancel).await.unwrap();
        assert_eq!(outcome, RemoveOutcome::Cancelled { removed: 0 });
        assert!(proj.join("top.txt").exists());

        // Отмена после первого удаления: остальное цело.
        let flag = std::sync::Arc::new(AtomicBool::new(false));
        let mut fs = Recording::new();
        fs.cancel_after = Some((1, flag.clone()));
        let outcome = remove_tree(&fs, &proj.to_string_lossy(), &flag).await.unwrap();
        assert_eq!(outcome, RemoveOutcome::Cancelled { removed: 1 });
        assert!(!proj.join("top.txt").exists());
        assert!(proj.join("a/one.bin").exists());
        assert!(proj.is_dir());
    }

    #[tokio::test]
    async fn removing_what_is_not_there_is_an_error_with_the_path() {
        let root = scratch("rm-missing");
        let gone = root.join("nope");
        let err = remove_tree(&LocalTree, &gone.to_string_lossy(), &AtomicBool::new(false)).await.unwrap_err();
        assert_eq!(err.path, gone.to_string_lossy());
        assert_eq!(err.removed, 0);
    }

    // ── Имена от сервера (безопасность) ──────────────────────────────────

    /// Сервер-подделка: в корне лежит одна запись с заданным именем.
    struct Evil {
        name: String,
        kind: NodeKind,
    }

    #[async_trait]
    impl TreeFs for Evil {
        fn join(&self, d: &str, n: &str) -> String { format!("{}/{n}", d.trim_end_matches('/')) }
        async fn kind_of(&self, _p: &str) -> Result<Option<(NodeKind, u64)>, String> {
            Ok(Some((NodeKind::Dir, 0)))
        }
        async fn list(&self, d: &str) -> Result<Vec<Node>, String> {
            if d == "/srv/tree" {
                Ok(vec![Node { name: self.name.clone(), kind: self.kind, size: 3 }])
            } else {
                Ok(Vec::new())
            }
        }
        async fn mkdir(&self, _p: &str) -> Result<(), String> { Err("только чтение".into()) }
        async fn open_read(&self, _p: &str) -> Result<Box<dyn AsyncRead + Unpin + Send>, String> {
            Ok(Box::new(std::io::Cursor::new(b"abc".to_vec())))
        }
        async fn create_write(&self, _p: &str) -> Result<Box<dyn AsyncWrite + Unpin + Send>, String> {
            Err("только чтение".into())
        }
        async fn remove_file(&self, _p: &str) -> Result<(), String> { Err("только чтение".into()) }
        async fn remove_dir(&self, _p: &str) -> Result<(), String> { Err("только чтение".into()) }
        async fn replace_with(&self, _t: &str, _p: &str) -> Result<(), String> {
            Err("только чтение".into())
        }
        fn is_remote(&self) -> bool { true }
    }

    /// Другой сервер: запоминает всё, что в него пытались записать.
    struct Sink(std::sync::Mutex<Vec<String>>);

    #[async_trait]
    impl TreeFs for Sink {
        fn join(&self, d: &str, n: &str) -> String { format!("{}/{n}", d.trim_end_matches('/')) }
        async fn kind_of(&self, _p: &str) -> Result<Option<(NodeKind, u64)>, String> { Ok(None) }
        async fn list(&self, _d: &str) -> Result<Vec<Node>, String> { Ok(Vec::new()) }
        async fn mkdir(&self, p: &str) -> Result<(), String> {
            self.0.lock().unwrap().push(format!("mkdir {p}"));
            Ok(())
        }
        async fn open_read(&self, _p: &str) -> Result<Box<dyn AsyncRead + Unpin + Send>, String> {
            Err("не читается".into())
        }
        async fn create_write(&self, p: &str) -> Result<Box<dyn AsyncWrite + Unpin + Send>, String> {
            self.0.lock().unwrap().push(format!("create {p}"));
            Ok(Box::new(tokio::io::sink()))
        }
        async fn remove_file(&self, _p: &str) -> Result<(), String> { Ok(()) }
        async fn remove_dir(&self, _p: &str) -> Result<(), String> { Ok(()) }
        async fn replace_with(&self, _t: &str, _p: &str) -> Result<(), String> { Ok(()) }
        fn is_remote(&self) -> bool { true }
    }

    const BAD_NAMES: [&str; 7] = ["../x", "a/../../x", "/abs", "..", "", "a\0b", "dir/x"];

    #[tokio::test]
    async fn a_bad_name_from_the_server_stops_the_download_and_writes_nothing_outside() {
        for bad in BAD_NAMES {
            for kind in [NodeKind::File, NodeKind::Dir] {
                let root = scratch("evil-down");
                let dst = root.join("dest");
                std::fs::create_dir_all(&dst).unwrap();
                let src = Evil { name: bad.to_string(), kind };
                let mut cb = |_p: Progress| {};
                let result = copy_tree(
                    &src,
                    "/srv/tree",
                    "tree",
                    true,
                    &LocalTree,
                    &dst.to_string_lossy(),
                    OnConflict::Rename,
                    &AtomicBool::new(false),
                    &mut cb,
                )
                .await;
                let err = result.expect_err(bad);
                assert_eq!(err.message, UNSAFE_NAME, "{bad:?}");
                // Вне папки назначения — ничего, внутри — тоже (дерево не начато).
                let outside: Vec<_> = std::fs::read_dir(&root)
                    .unwrap()
                    .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
                    .collect();
                assert_eq!(outside, ["dest"], "{bad:?}");
                assert_eq!(std::fs::read_dir(&dst).unwrap().count(), 0, "{bad:?}");
            }
        }
    }

    #[tokio::test]
    async fn a_bad_name_from_the_server_stops_a_server_to_server_copy() {
        for bad in BAD_NAMES {
            let src = Evil { name: bad.to_string(), kind: NodeKind::File };
            let dst = Sink(std::sync::Mutex::new(Vec::new()));
            let mut cb = |_p: Progress| {};
            let err = copy_tree(
                &src,
                "/srv/tree",
                "tree",
                true,
                &dst,
                "/dst",
                OnConflict::Rename,
                &AtomicBool::new(false),
                &mut cb,
            )
            .await
            .expect_err(bad);
            assert_eq!(err.message, UNSAFE_NAME, "{bad:?}");
            assert!(dst.0.lock().unwrap().is_empty(), "{bad:?}: записано {:?}", dst.0.lock().unwrap());
        }
    }

    #[tokio::test]
    async fn a_bad_name_from_the_server_stops_a_delete_and_a_count() {
        let src = Evil { name: "../x".into(), kind: NodeKind::File };
        let err = remove_tree(&src, "/srv/tree", &AtomicBool::new(false)).await.unwrap_err();
        assert_eq!(err.message, UNSAFE_NAME);
        let err = stat_tree(&src, "/srv/tree").await.unwrap_err();
        assert_eq!(err.message, UNSAFE_NAME);
    }

    #[test]
    fn the_second_line_refuses_dot_parts_and_paths_that_leave_the_folder() {
        assert!(under(&LocalTree, "/d", "a/../b").is_err());
        assert!(under(&LocalTree, "/d", "./b").is_err());
        assert_eq!(under(&LocalTree, "/d", "a/b").unwrap(), "/d/a/b");
        assert!(stays_inside(&LocalTree, "/d", "/d/a"));
        assert!(!stays_inside(&LocalTree, "/d", "/e/a"));
        assert!(!stays_inside(&LocalTree, "/d", "/d/../e"));
        assert!(!stays_inside(&LocalTree, "/d", "/d/a/../../x"));
        // `..` в самой выбранной папке — её выбор, не вина сервера.
        assert!(stays_inside(&LocalTree, "/d/../e", "/d/../e/a"));
        assert!(stays_inside(&LocalTree, "/d", "/d"));
        // На сервере проверять нечего.
        assert!(stays_inside(&Sink(Default::default()), "/d", "/e"));
        // `\` и `:` — отказ только на Windows; на Linux это обычные буквы.
        assert_eq!(name_is_unsafe_for(&LocalTree, "a\\b"), cfg!(windows));
        assert_eq!(name_is_unsafe_for(&LocalTree, "a:b"), cfg!(windows));
        assert!(!name_is_unsafe("a\\b") && !name_is_unsafe("a:b"));
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn on_windows_a_backslash_name_from_the_server_stops_the_download() {
        let root = scratch("evil-win");
        let dst = root.join("dest");
        std::fs::create_dir_all(&dst).unwrap();
        for bad in ["..\\x", "C:x", "file:stream"] {
            let src = Evil { name: bad.to_string(), kind: NodeKind::File };
            let mut cb = |_p: Progress| {};
            let err = copy_tree(
                &src, "/srv/tree", "tree", true, &LocalTree, &dst.to_string_lossy(),
                OnConflict::Rename, &AtomicBool::new(false), &mut cb,
            )
            .await
            .expect_err(bad);
            assert_eq!(err.message, NAME_NOT_FOR_WINDOWS, "{bad:?}");
        }
    }

    #[test]
    fn windows_forbids_separators_streams_and_device_names_on_every_system() {
        for bad in [
            "a\\b", "отчёт 12:30.txt", "C:x", "CON", "con", "nul.txt", "aux.c", "Prn ", "COM1",
            "com9.log", "LPT3", "COM0", "lpt0.txt", "COM¹", "LPT².txt", "CONIN$", "conout$",
        ] {
            assert!(windows_forbids(bad), "{bad:?}");
        }
        for ok in [
            "console.txt", "COM10", "COMX", "com", "nulled", "auxiliary.c", "LPT", "a.nul",
            "report.txt", "mnt-data",
        ] {
            assert!(!windows_forbids(ok), "{ok:?}");
        }
    }

    #[test]
    fn the_windows_reason_is_separate_from_the_unsafe_one() {
        // `/` и `..` — всегда угроза; `:` и `\` — только несовместимость Windows.
        assert_eq!(name_refusal_for(&LocalTree, "a/b"), Some(UNSAFE_NAME));
        assert_eq!(name_refusal_for(&LocalTree, ".."), Some(UNSAFE_NAME));
        let colon = if cfg!(windows) { Some(NAME_NOT_FOR_WINDOWS) } else { None };
        assert_eq!(name_refusal_for(&LocalTree, "отчёт 12:30.txt"), colon);
        assert_eq!(name_refusal_for(&LocalTree, "a\\b"), colon);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn on_unix_a_backslash_in_a_name_is_just_a_letter() {
        let root = scratch("evil-unix");
        let dst = root.join("dest");
        std::fs::create_dir_all(&dst).unwrap();
        let src = Evil { name: "mnt-data\\x2ddisk.mount".into(), kind: NodeKind::File };
        let mut cb = |_p: Progress| {};
        copy_tree(
            &src, "/srv/tree", "tree", true, &LocalTree, &dst.to_string_lossy(),
            OnConflict::Rename, &AtomicBool::new(false), &mut cb,
        )
        .await
        .unwrap();
        assert!(dst.join("tree/mnt-data\\x2ddisk.mount").is_file());
    }
}
