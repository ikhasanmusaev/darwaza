//! Какие алгоритмы предлагаем серверу.
//!
//! Список свой, а не библиотечный: russh с новыми версиями убирает из набора по
//! умолчанию старое (MAC на SHA-1 в 0.60.2, группы DH 15–18 в 0.67), и сервер, к
//! которому вчера подключались, сегодня перестал бы отвечать. Убирать отсюда —
//! только отдельным решением.
//!
//! Порядок — порядок предпочтения: сервер берёт первое, что умеет и сам.

use russh::{cipher, kex, mac, Preferred};
use std::borrow::Cow;

const KEX: &[kex::Name] = &[
    // Гибрид с постквантовой частью: записанное сегодня не расшифруют позже.
    kex::MLKEM768X25519_SHA256,
    kex::CURVE25519,
    kex::CURVE25519_PRE_RFC_8731,
    kex::DH_GEX_SHA256,
    kex::DH_G18_SHA512,
    kex::DH_G17_SHA512,
    kex::DH_G16_SHA512,
    kex::DH_G15_SHA512,
    kex::DH_G14_SHA256,
    kex::EXTENSION_SUPPORT_AS_CLIENT,
    kex::EXTENSION_SUPPORT_AS_SERVER,
    kex::EXTENSION_OPENSSH_STRICT_KEX_AS_CLIENT,
    kex::EXTENSION_OPENSSH_STRICT_KEX_AS_SERVER,
];

const CIPHER: &[cipher::Name] = &[
    cipher::CHACHA20_POLY1305,
    cipher::AES_256_GCM,
    cipher::AES_256_CTR,
    cipher::AES_192_CTR,
    cipher::AES_128_CTR,
];

const MAC: &[mac::Name] = &[
    mac::HMAC_SHA512_ETM,
    mac::HMAC_SHA256_ETM,
    mac::HMAC_SHA512,
    mac::HMAC_SHA256,
    // Только для старых серверов: новые выберут что-то выше.
    mac::HMAC_SHA1_ETM,
    mac::HMAC_SHA1,
];

pub fn preferred() -> Preferred {
    Preferred {
        kex: Cow::Borrowed(KEX),
        cipher: Cow::Borrowed(CIPHER),
        mac: Cow::Borrowed(MAC),
        ..Preferred::DEFAULT
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use russh::keys::{Algorithm, PrivateKey, PublicKeyOrCertificate};
    use russh::{client, server, Channel, ChannelId, ChannelMsg};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    fn names<T: AsRef<str>>(list: &[T]) -> Vec<&str> {
        list.iter().map(AsRef::as_ref).collect()
    }

    /// Всё, что предлагала версия 0.2 (russh 0.52.1). Строка пропала отсюда —
    /// у кого-то перестал открываться старый сервер.
    #[test]
    fn nothing_that_worked_before_is_dropped() {
        let p = preferred();
        let kex = names(&p.kex);
        assert_eq!(kex[0], "mlkem768x25519-sha256");
        for name in [
            "curve25519-sha256",
            "curve25519-sha256@libssh.org",
            "diffie-hellman-group-exchange-sha256",
            "diffie-hellman-group18-sha512",
            "diffie-hellman-group17-sha512",
            "diffie-hellman-group16-sha512",
            "diffie-hellman-group15-sha512",
            "diffie-hellman-group14-sha256",
            "kex-strict-c-v00@openssh.com",
        ] {
            assert!(kex.contains(&name), "{name}");
        }
        assert_eq!(
            names(&p.cipher),
            [
                "chacha20-poly1305@openssh.com",
                "aes256-gcm@openssh.com",
                "aes256-ctr",
                "aes192-ctr",
                "aes128-ctr",
            ]
        );
        assert_eq!(
            names(&p.mac),
            [
                "hmac-sha2-512-etm@openssh.com",
                "hmac-sha2-256-etm@openssh.com",
                "hmac-sha2-512",
                "hmac-sha2-256",
                "hmac-sha1-etm@openssh.com",
                "hmac-sha1",
            ]
        );
        let keys: Vec<&str> = p.key.iter().map(|k| k.as_str()).collect();
        assert_eq!(
            keys,
            [
                "ssh-ed25519",
                "ecdsa-sha2-nistp256",
                "ecdsa-sha2-nistp384",
                "ecdsa-sha2-nistp521",
                "rsa-sha2-512",
                "rsa-sha2-256",
                "ssh-rsa",
            ]
        );
        // Сертификаты серверов не предлагаем: удостоверяющих центров мы не знаем.
        assert!(p.host_key_certificates.is_empty());
    }

    struct EchoServer;

    impl server::Handler for EchoServer {
        type Error = russh::Error;

        async fn auth_password(&mut self, _: &str, _: &str) -> Result<server::Auth, Self::Error> {
            Ok(server::Auth::Accept)
        }

        async fn channel_open_session(
            &mut self,
            _channel: Channel<server::Msg>,
            reply: server::ChannelOpenHandle,
            _session: &mut server::Session,
        ) -> Result<(), Self::Error> {
            reply.accept().await;
            Ok(())
        }

        async fn data(
            &mut self,
            channel: ChannelId,
            data: &[u8],
            session: &mut server::Session,
        ) -> Result<(), Self::Error> {
            session.data(channel, data.to_vec())
        }
    }

    /// Каждый обмен ключами: чем договорились.
    #[derive(Clone, Default)]
    struct Seen(Arc<Mutex<Vec<(String, String, String)>>>);

    impl client::Handler for Seen {
        type Error = russh::Error;

        async fn check_server_key(
            &mut self,
            _key: &PublicKeyOrCertificate,
        ) -> Result<bool, Self::Error> {
            Ok(true)
        }

        async fn kex_done(
            &mut self,
            _secret: Option<&[u8]>,
            names: &russh::Names,
            _session: &mut client::Session,
        ) -> Result<(), Self::Error> {
            self.0.lock().unwrap().push((
                names.kex.as_ref().to_string(),
                names.client_cipher.as_ref().to_string(),
                names.client_mac.as_ref().to_string(),
            ));
            Ok(())
        }
    }

    /// Подключиться нашим набором к серверу с таким набором и войти.
    async fn connect(theirs: Preferred) -> (client::Handle<Seen>, Seen) {
        let key = PrivateKey::random(&mut russh::keys::key::safe_rng(), Algorithm::Ed25519).unwrap();
        let mut config = server::Config::default();
        config.keys = vec![key];
        config.preferred = theirs;
        let config = Arc::new(config);
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let running = server::run_stream(config, socket, EchoServer).await.unwrap();
            let _ = running.await;
        });
        let seen = Seen::default();
        let mut ours = client::Config::default();
        ours.preferred = preferred();
        let ours = Arc::new(ours);
        let mut session = client::connect(ours, addr, seen.clone()).await.unwrap();
        assert!(session.authenticate_password("u", "p").await.unwrap().success());
        (session, seen)
    }

    async fn echo(channel: &mut Channel<client::Msg>, text: &[u8]) {
        channel.data(text).await.unwrap();
        let wait = async {
            loop {
                match channel.wait().await {
                    Some(ChannelMsg::Data { data }) => return data.to_vec(),
                    Some(_) => {}
                    None => panic!("канал закрылся"),
                }
            }
        };
        let got = tokio::time::timeout(Duration::from_secs(10), wait).await.unwrap();
        assert_eq!(got, text);
    }

    /// Сервер, который умеет только старое: группу 16 и MAC на SHA-1.
    #[tokio::test]
    async fn an_old_server_still_connects() {
        let (session, seen) = connect(Preferred {
            kex: Cow::Borrowed(&[kex::DH_G16_SHA512]),
            cipher: Cow::Borrowed(&[cipher::AES_256_CTR]),
            mac: Cow::Borrowed(&[mac::HMAC_SHA1]),
            ..Preferred::DEFAULT
        })
        .await;
        let mut channel = session.channel_open_session().await.unwrap();
        echo(&mut channel, b"old").await;
        assert_eq!(
            seen.0.lock().unwrap()[0],
            (
                "diffie-hellman-group16-sha512".to_string(),
                "aes256-ctr".to_string(),
                "hmac-sha1".to_string()
            )
        );
    }

    /// Новый сервер: постквантовый обмен, и повторный обмен не рвёт канал.
    #[tokio::test]
    async fn a_new_server_gets_the_hybrid_and_survives_a_rekey() {
        let (session, seen) = connect(Preferred::DEFAULT).await;
        let mut channel = session.channel_open_session().await.unwrap();
        echo(&mut channel, b"before").await;
        session.rekey_soon().await.unwrap();
        for _ in 0..100 {
            if seen.0.lock().unwrap().len() > 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        echo(&mut channel, b"after").await;
        let seen = seen.0.lock().unwrap();
        assert!(seen.len() > 1, "повторного обмена не было");
        assert!(seen.iter().all(|(kex, _, _)| kex == "mlkem768x25519-sha256"), "{seen:?}");
    }
}
