//! Собранные выводы проб. Проверки читают отсюда, в том числе чужие данные
//! (решение «можно ли войти по паролю» нужно и SSH, и файрволу).

use super::text::Output;
use super::Reason;

/// Результат одной пробы: разобранный вывод или причина, почему его нет.
pub type Slot = Option<Result<Output, Reason>>;

#[derive(Default)]
pub struct Collected {
    pub ssh: Slot,
    pub accounts: Slot,
    pub updates: Slot,
    pub kernel: Slot,
    pub network: Slot,
    pub certs: Slot,
    /// Пробы TLS по портам.
    pub tls: Vec<(u16, Result<Output, Reason>)>,
    /// Пробы TLS отработали (или портов для них не нашлось).
    pub tls_ran: bool,
}

impl Collected {
    /// Под root или нет шла первая ответившая проба.
    pub fn root(&self) -> Option<bool> {
        [
            &self.ssh,
            &self.accounts,
            &self.updates,
            &self.network,
            &self.certs,
        ]
        .into_iter()
        .find_map(|slot| match slot {
            Some(Ok(out)) if out.get("uid").is_some() => Some(out.is_root()),
            _ => None,
        })
    }
}
