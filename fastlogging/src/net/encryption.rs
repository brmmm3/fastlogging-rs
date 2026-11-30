use ring::{aead, error::Unspecified};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum EncryptionMethod {
    NONE,
    AuthKey(Vec<u8>),
    AES(Vec<u8>),
}

impl EncryptionMethod {
    pub fn is_encrypted(&self) -> bool {
        matches!(self, Self::AES(_))
    }

    pub fn key(&self) -> Option<&[u8]> {
        match self {
            Self::NONE => None,
            Self::AuthKey(key) => Some(key),
            Self::AES(key) => Some(key),
        }
    }

    pub fn key_cloned(&self) -> Option<Vec<u8>> {
        match self {
            Self::NONE => None,
            Self::AuthKey(key) => Some(key.to_vec()),
            Self::AES(key) => Some(key.to_vec()),
        }
    }

    pub fn len(&self) -> usize {
        match self {
            Self::NONE => 0,
            Self::AuthKey(key) => key.len(),
            Self::AES(key) => key.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        match self {
            Self::NONE => true,
            Self::AuthKey(key) => key.is_empty(),
            Self::AES(key) => key.is_empty(),
        }
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut bytes = Vec::new();
        match self {
            Self::NONE => {
                bytes.push(0);
            }
            Self::AuthKey(key) => {
                bytes.push(1);
                bytes.extend(key);
            }
            Self::AES(key) => {
                bytes.push(2);
                bytes.extend(key);
            }
        }
        bytes
    }
}

#[derive(Debug)]
pub struct NonceGenerator {
    last_nonce: u64,
}

impl NonceGenerator {
    pub fn new() -> Self {
        Self { last_nonce: 0 }
    }
}

impl Default for NonceGenerator {
    fn default() -> Self {
        Self::new()
    }
}

impl aead::NonceSequence for NonceGenerator {
    fn advance(&mut self) -> Result<aead::Nonce, Unspecified> {
        self.last_nonce += self.last_nonce.checked_add(1).ok_or(Unspecified)?;
        let mut nonce = [0u8; 12];
        nonce[0..8].copy_from_slice(&self.last_nonce.to_le_bytes()); // 0 guarantees that this is correct lmao
        Ok(aead::Nonce::assume_unique_for_key(nonce))
    }
}

#[cfg(test)]
mod tests {
    use ring::aead::NonceSequence;

    use super::{EncryptionMethod, NonceGenerator};

    #[test]
    fn encryption_methods_expose_keys_and_wire_tags() {
        let none = EncryptionMethod::NONE;
        assert!(!none.is_encrypted());
        assert_eq!(none.key(), None);
        assert_eq!(none.key_cloned(), None);
        assert_eq!(none.len(), 0);
        assert!(none.is_empty());
        assert_eq!(none.to_bytes(), [0]);

        for (method, tag) in [
            (EncryptionMethod::AuthKey(vec![1, 2, 3]), 1),
            (EncryptionMethod::AES(vec![4, 5, 6]), 2),
        ] {
            let key = method.key().unwrap();
            assert_eq!(method.key_cloned().as_deref(), Some(key));
            assert_eq!(method.len(), 3);
            assert!(!method.is_empty());
            assert_eq!(method.to_bytes(), [tag, key[0], key[1], key[2]]);
            assert_eq!(method.is_encrypted(), tag == 2);
        }

        for method in [
            EncryptionMethod::AuthKey(Vec::new()),
            EncryptionMethod::AES(Vec::new()),
        ] {
            assert_eq!(method.key(), Some([].as_slice()));
            assert!(method.is_empty());
            assert_eq!(method.len(), 0);
        }
    }

    #[test]
    fn nonce_generator_increments_and_default_starts_at_one() {
        let mut nonce_generator = NonceGenerator::default();
        nonce_generator.advance().unwrap();
        assert_eq!(nonce_generator.last_nonce, 1);
        nonce_generator.advance().unwrap();
        assert_eq!(nonce_generator.last_nonce, 3);

        let mut overflow = NonceGenerator {
            last_nonce: u64::MAX,
        };
        assert!(overflow.advance().is_err());
    }
}
