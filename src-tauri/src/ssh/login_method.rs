//! Чем Darwaza вошла на сервер (#321, К2, требование 14 из `11-protection.md`).
//!
//! Это знает ядро, а не сервер: если сервер отверг ключ, вход продолжается
//! ответами на вопросы (`authenticate_hop`), и по записи сервера «ключ» этого
//! не видно. «Защита» не выключит вход по паролю тому, кто вошёл не по ключу:
//! после этого он не вошёл бы вовсе.

use serde::Serialize;

/// Чем человек вошёл на последний, целевой, сервер цепочки.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum LoginMethod {
    /// Ключ из файла, принят сервером.
    Key,
    /// Ключ из ssh-agent, принят сервером.
    Agent,
    /// Пароль.
    Password,
    /// Ключ принят частично, остальное — ответами на вопросы (второй фактор).
    KeyThenQuestions,
    /// Пароль принят частично, остальное — ответами на вопросы.
    PasswordThenQuestions,
    /// Выбранный способ сервер отверг, вошли только ответами на вопросы.
    Questions,
}

impl LoginMethod {
    /// Сервер принял ключ (файл или агент), пусть и вместе со вторым фактором.
    pub fn by_key(self) -> bool {
        matches!(
            self,
            LoginMethod::Key | LoginMethod::Agent | LoginMethod::KeyThenQuestions
        )
    }
}

/// Что человек выбрал первым методом.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum First {
    Password,
    Key,
    Agent,
}

/// Что ответил сервер на первый метод.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Вошли сразу.
    Accepted,
    /// Метод принят, но сервер хочет ещё (`partial_success`).
    Partial,
    /// Метод отвергнут.
    Rejected,
}

/// Метод входа по итогам. `questions_answered` — вход завершён ответами на
/// вопросы; без них итог определяется только первым методом. `None` — вход не
/// состоялся.
pub fn login_method(
    first: First,
    outcome: Outcome,
    questions_answered: bool,
) -> Option<LoginMethod> {
    match (outcome, questions_answered) {
        (Outcome::Accepted, _) => Some(match first {
            First::Password => LoginMethod::Password,
            First::Key => LoginMethod::Key,
            First::Agent => LoginMethod::Agent,
        }),
        (Outcome::Partial, true) => Some(match first {
            First::Key | First::Agent => LoginMethod::KeyThenQuestions,
            First::Password => LoginMethod::PasswordThenQuestions,
        }),
        (Outcome::Rejected, true) => Some(LoginMethod::Questions),
        // Частично принято и ответов нет — вход не состоялся.
        (Outcome::Partial, false) | (Outcome::Rejected, false) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rejected_key_followed_by_answers_is_not_by_key() {
        let m = login_method(First::Key, Outcome::Rejected, true).unwrap();
        assert_eq!(m, LoginMethod::Questions);
        assert!(!m.by_key());
        let m = login_method(First::Agent, Outcome::Rejected, true).unwrap();
        assert!(!m.by_key());
    }

    #[test]
    fn an_accepted_key_is_by_key_with_or_without_a_second_factor() {
        assert!(login_method(First::Key, Outcome::Accepted, false)
            .unwrap()
            .by_key());
        assert!(login_method(First::Agent, Outcome::Accepted, false)
            .unwrap()
            .by_key());
        let m = login_method(First::Key, Outcome::Partial, true).unwrap();
        assert_eq!(m, LoginMethod::KeyThenQuestions);
        assert!(m.by_key());
    }

    #[test]
    fn a_password_is_never_by_key() {
        for outcome in [Outcome::Accepted, Outcome::Partial] {
            let m = login_method(First::Password, outcome, outcome == Outcome::Partial).unwrap();
            assert!(!m.by_key(), "{m:?}");
        }
        assert_eq!(
            login_method(First::Password, Outcome::Partial, true),
            Some(LoginMethod::PasswordThenQuestions)
        );
    }

    #[test]
    fn no_login_is_no_method() {
        assert_eq!(login_method(First::Key, Outcome::Rejected, false), None);
        assert_eq!(login_method(First::Key, Outcome::Partial, false), None);
    }
}
