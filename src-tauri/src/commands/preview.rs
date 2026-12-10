//! Предпросмотр файла на сервере и на компьютере (#263). Правила — в
//! `crate::preview`.

use crate::preview::{bytes_to_read, describe, Preview, MAGIC_LEN};
use crate::AppState;
use russh_sftp::protocol::FileType;
use std::time::Duration;
use tauri::State;
use tokio::io::{AsyncRead, AsyncReadExt};
use uuid::Uuid;

/// Дольше этого предпросмотр не ждём: открывают его ради быстрого взгляда.
const PREVIEW_TIMEOUT: Duration = Duration::from_secs(60);

fn map_err<E: std::fmt::Display>(e: E) -> String {
    crate::errors::opaque("preview", e)
}

/// Прочитать начало и столько, сколько нужно по содержимому.
async fn read_preview<R: AsyncRead + Unpin>(mut reader: R, size: u64) -> std::io::Result<Vec<u8>> {
    let mut head = vec![0u8; MAGIC_LEN];
    let mut filled = 0;
    while filled < MAGIC_LEN {
        let n = reader.read(&mut head[filled..]).await?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    head.truncate(filled);
    if filled < MAGIC_LEN {
        return Ok(head);
    }
    let want = bytes_to_read(&head, size);
    if want > head.len() as u64 {
        let rest = want - head.len() as u64;
        reader.take(rest).read_to_end(&mut head).await?;
    }
    Ok(head)
}

/// Предпросмотр файла на сервере: текст, картинка или «двоичный».
#[tauri::command]
pub async fn sftp_preview(
    state: State<'_, AppState>,
    session_id: Uuid,
    path: String,
) -> Result<Preview, String> {
    let sftp = super::sftp::sftp_for(&state, session_id).await?;
    let work = async {
        // `metadata` идёт по ссылкам: смотрят содержимое цели.
        let meta = sftp.metadata(path.clone()).await.map_err(map_err)?;
        if meta.file_type() != FileType::File {
            // Папки, устройства и трубы: читать нечего, а труба ещё и не
            // вернётся никогда.
            return Err(map_err(format!("{path}: это не обычный файл")));
        }
        let size = meta.size.unwrap_or(0);
        let file = sftp.open(path.clone()).await.map_err(map_err)?;
        let head = read_preview(file, size).await.map_err(map_err)?;
        Ok(describe(&head, size))
    };
    tokio::time::timeout(PREVIEW_TIMEOUT, work)
        .await
        .map_err(|_| map_err("предпросмотр не уложился в минуту"))?
}

/// То же для файла на компьютере.
#[tauri::command]
pub async fn local_preview(path: String) -> Result<Preview, String> {
    let meta = tokio::fs::metadata(&path).await.map_err(map_err)?;
    if !meta.is_file() {
        return Err(map_err(format!("{path}: это не обычный файл")));
    }
    let size = meta.len();
    let file = tokio::fs::File::open(&path).await.map_err(map_err)?;
    let head = read_preview(file, size).await.map_err(map_err)?;
    Ok(describe(&head, size))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preview::{PreviewKind, TEXT_LIMIT};

    async fn preview_of(name: &str, data: &[u8]) -> Preview {
        let path = std::env::temp_dir().join(format!("darwaza-preview-{}-{name}", std::process::id()));
        std::fs::write(&path, data).unwrap();
        let p = local_preview(path.to_string_lossy().to_string()).await.unwrap();
        std::fs::remove_file(&path).ok();
        p
    }

    #[tokio::test]
    async fn real_files_are_previewed() {
        let text = preview_of("conf", "listen 80;\n".as_bytes()).await;
        assert_eq!(text.kind, PreviewKind::Text);
        assert_eq!(text.text.as_deref(), Some("listen 80;\n"));

        let big = preview_of("log", &vec![b'a'; TEXT_LIMIT * 3]).await;
        assert!(big.truncated);
        assert_eq!(big.text.map(|t| t.len()), Some(TEXT_LIMIT));

        let png = preview_of("img", b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDRxxxxxxxx").await;
        assert_eq!(png.kind, PreviewKind::Image);

        let elf = preview_of("bin", b"\x7fELF\x02\x01\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00\x03\x00").await;
        assert_eq!(elf.kind, PreviewKind::Binary);
    }

    #[tokio::test]
    async fn a_folder_is_refused() {
        assert!(local_preview(std::env::temp_dir().to_string_lossy().to_string())
            .await
            .is_err());
    }
}
