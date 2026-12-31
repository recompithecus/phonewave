//! Secret Service transport for both item readers and writers. Only the
//! library primitives are used: no oo7 daemon, file backend or plain session.
use oo7::{Key, crypto};
use zeroize::Zeroizing;

pub const ALGORITHM: &str = "dh-ietf1024-sha256-aes128-cbc-pkcs7";
#[derive(Debug)]
pub struct Error;
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret Service session failed")
    }
}
impl std::error::Error for Error {}
impl From<crypto::Error> for Error {
    fn from(_: crypto::Error) -> Self {
        Self
    }
}

pub struct Sealed {
    pub iv: Vec<u8>,
    pub value: Vec<u8>,
}
enum State {
    Pending(Key),
    Ready(Key),
}
pub struct Session {
    state: State,
    public: Key,
}
impl Session {
    pub fn new() -> Result<Self, Error> {
        let private = Key::generate_private_key()?;
        let public = Key::generate_public_key(&private)?;
        Ok(Self {
            state: State::Pending(private),
            public,
        })
    }
    pub fn public(&self) -> &[u8] {
        self.public.as_ref()
    }
    pub fn open(&mut self, peer: &[u8]) -> Result<(), Error> {
        let State::Pending(private) = &self.state else {
            return Err(Error);
        };
        let first = peer.iter().position(|b| *b != 0).ok_or(Error)?;
        if peer.len() > 128 || peer[first..] == [1] {
            return Err(Error);
        }
        self.state = State::Ready(Key::generate_aes_key(private, &Key::new(peer.to_vec()))?);
        Ok(())
    }
    pub fn seal(&self, plain: &[u8]) -> Result<Sealed, Error> {
        let State::Ready(key) = &self.state else {
            return Err(Error);
        };
        let iv = crypto::generate_iv()?;
        let value = crypto::encrypt(plain, key, &iv)?;
        Ok(Sealed { iv, value })
    }
    pub fn unseal(&self, sealed: &Sealed) -> Result<Zeroizing<Vec<u8>>, Error> {
        let State::Ready(key) = &self.state else {
            return Err(Error);
        };
        if sealed.iv.len() != 16
            || sealed.value.is_empty()
            || !sealed.value.len().is_multiple_of(16)
        {
            return Err(Error);
        }
        Ok(crypto::decrypt(&sealed.value, key, &sealed.iv)?)
    }
}
