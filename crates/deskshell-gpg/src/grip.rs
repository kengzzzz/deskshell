//! libgcrypt's keygrip of an ssh public key blob, the name of the key's file in `private-keys-v1.d`.

use sha1::{Digest, Sha1};

use crate::keys::Keygrip;

/// Curve parameters as libgcrypt hashes them: big endian with leading zero bytes dropped.
struct Curve {
    p: &'static str,
    a: &'static str,
    b: &'static str,
    g: &'static str,
    n: &'static str,
}

const P256: Curve = Curve {
    p: "ffffffff00000001000000000000000000000000ffffffffffffffffffffffff",
    a: "ffffffff00000001000000000000000000000000fffffffffffffffffffffffc",
    b: "5ac635d8aa3a93e7b3ebbd55769886bc651d06b0cc53b0f63bce3c3e27d2604b",
    g: "046b17d1f2e12c4247f8bce6e563a440f277037d812deb33a0f4a13945d898c2964fe342e2fe1a7f\
        9b8ee7eb4a7c0f9e162bce33576b315ececbb6406837bf51f5",
    n: "ffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551",
};
const P384: Curve = Curve {
    p: "fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffeffffffff00000000\
        00000000ffffffff",
    a: "fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffeffffffff00000000\
        00000000fffffffc",
    b: "b3312fa7e23ee7e4988e056be3f82d19181d9c6efe8141120314088f5013875ac656398d8a2ed19d\
        2a85c8edd3ec2aef",
    g: "04aa87ca22be8b05378eb1c71ef320ad746e1d3b628ba79b9859f741e082542a385502f25dbf5529\
        6c3a545e3872760ab73617de4a96262c6f5d9e98bf9292dc29f8f41dbd289a147ce9da3113b5f0b8\
        c00a60b1ce1d7e819d7a431d7c90ea0e5f",
    n: "ffffffffffffffffffffffffffffffffffffffffffffffffc7634d81f4372ddf581a0db248b0a77a\
        ecec196accc52973",
};
const P521: Curve = Curve {
    p: "01ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff\
        ffffffffffffffffffffffffffffffffffffffffffffffffffff",
    a: "01ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff\
        fffffffffffffffffffffffffffffffffffffffffffffffffffc",
    b: "51953eb9618e1c9a1f929a21a0b68540eea2da725b99b315f3b8b489918ef109e156193951ec7e93\
        7b1652c0bd3bb1bf073573df883d2c34f1ef451fd46b503f00",
    g: "0400c6858e06b70404e9cd9e3ecb662395b4429c648139053fb521f828af606b4d3dbaa14b5e77ef\
        e75928fe1dc127a2ffa8de3348b3c1856a429bf97e7e31c2e5bd66011839296a789a3bc0045c8a5f\
        b42c7d1bd998f54449579b446817afbd17273e662c97ee72995ef42640c550b9013fad0761353c70\
        86a272c24088be94769fd16650",
    n: "01fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffa51868783bf2f\
        966b7fcc0148f709a5d03bb5c9b8899c47aebb6fb71e91386409",
};
/// libgcrypt keeps Ed25519's a and b as -1 and -d, which hash as their magnitudes.
const ED25519: Curve = Curve {
    p: "7fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffed",
    a: "01",
    b: "2dfc9311d490018c7338bf8688861767ff8ff5b2bebe27548a14b235eca6874a",
    g: "04216936d3cd6e53fec0a4e231fdd6dc5c692cc7609525a7b2c9562d608f25d51a66666666666666\
        66666666666666666666666666666666666666666666666658",
    n: "1000000000000000000000000000000014def9dea2f79cd65812631a5cf5d3ed",
};

/// None for a key type no card holds, and for a malformed blob.
pub fn ssh_keygrip(blob: &[u8]) -> Option<Keygrip> {
    let mut blob = Reader(blob);
    let kind = blob.string()?;
    let digest = match kind {
        b"ssh-rsa" => {
            blob.string()?;
            Sha1::digest(blob.string()?)
        }
        b"ssh-ed25519" => {
            let q = blob.string()?;
            if q.len() != 32 {
                return None;
            }
            ecc(&ED25519, q)
        }
        _ => {
            let (name, curve) = nist(kind)?;
            if blob.string()? != name {
                return None;
            }
            ecc(curve, blob.string()?)
        }
    };
    if !blob.0.is_empty() {
        return None;
    }
    Some(Keygrip::from_digest(
        digest.as_slice().as_array()?,
    ))
}

fn nist(kind: &[u8]) -> Option<(&'static [u8], &'static Curve)> {
    match kind {
        b"ecdsa-sha2-nistp256" => Some((b"nistp256", &P256)),
        b"ecdsa-sha2-nistp384" => Some((b"nistp384", &P384)),
        b"ecdsa-sha2-nistp521" => Some((b"nistp521", &P521)),
        _ => None,
    }
}

/// The longest parameter, P-521's base point.
const PARAM_LEN: usize = 133;

fn ecc(curve: &Curve, q: &[u8]) -> sha1::digest::Output<Sha1> {
    let mut hash = Sha1::new();
    let mut buf = [0; PARAM_LEN];
    for (name, hex) in
        [(b'p', curve.p), (b'a', curve.a), (b'b', curve.b), (b'g', curve.g), (b'n', curve.n)]
    {
        let len = decode(hex, &mut buf);
        item(&mut hash, name, &buf[..len]);
    }
    item(&mut hash, b'q', q);
    hash.finalize()
}

fn item(hash: &mut Sha1, name: u8, value: &[u8]) {
    hash.update(b"(1:");
    hash.update([name]);
    hash.update(value.len().to_string());
    hash.update(b":");
    hash.update(value);
    hash.update(b")");
}

fn decode(hex: &str, out: &mut [u8]) -> usize {
    let (pairs, _) = hex.as_bytes().as_chunks::<2>();
    for (byte, [high, low]) in out.iter_mut().zip(pairs) {
        *byte = nibble(*high) << 4 | nibble(*low);
    }
    pairs.len()
}

fn nibble(digit: u8) -> u8 {
    match digit {
        b'0'..=b'9' => digit - b'0',
        b'a'..=b'f' => digit - b'a' + 10,
        _ => 0,
    }
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn string(&mut self) -> Option<&'a [u8]> {
        let (len, rest) = self.0.split_first_chunk::<4>()?;
        let len = usize::try_from(u32::from_be_bytes(*len)).ok()?;
        let (value, rest) = rest.split_at_checked(len)?;
        self.0 = rest;
        Some(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(text: &str) -> Vec<u8> {
        let mut out = vec![0; text.len() / 2];
        decode(text, &mut out);
        out
    }

    fn grip(blob: &[u8]) -> Option<String> {
        ssh_keygrip(blob).map(|grip| grip.as_str().to_owned())
    }

    /// Throwaway keys from ssh-keygen. Each grip comes from libgcrypt 1.12's
    /// `gcry_pk_get_keygrip` on the S-expression gpg-agent builds from the blob.
    const VECTORS: [(&str, &str); 5] = [
        (
            "0000001365636473612d736861322d6e69737470323536000000086e697374703235360000004104\
             e2c729d2d755011b40a8c7d2d88c937a497eec5d787103e11d69e4895c2cb731f9cf2455cf50b840\
             e9a576988a9dd511442b0c9af7ab9d4a29c240da74c2c1ce",
            "31B38FF36252AECFF0282EC8FB94E3A217082756",
        ),
        (
            "0000001365636473612d736861322d6e69737470333834000000086e697374703338340000006104\
             4400b5cd1188a712da15889def4b88a7854a43da04858325422873e6acef70228d65fef6633d8583\
             addad0d2be050abf29a94624545a1339f439eb07b54491afabd76df91ddfb5db75d513d8141596ef\
             fba2b101982bd56e5825d77618e63118",
            "871A129D043CC651B5CB3A6BE1B3A4B802A09B2F",
        ),
        (
            "0000001365636473612d736861322d6e69737470353231000000086e697374703532310000008504\
             00b57a72b85f8ce9e707109c65f094edaf26c9d47d4942aa8c0faafc0b66e7d6f3beb13f79140a7f\
             acb57dc7cb30e30ef6d771e42fc1d2785f7c78aa206d09c4b85a0156feef3c3942dddf38f7732f77\
             8af77fde41aa313a04b61c2265b9a0b96e19b56459adc9efded1e28131045519c0ae94e14d191868\
             769722068f1d52030f036631",
            "E70A47F41DAA91756C141D0A8A124955C922D5B1",
        ),
        (
            "0000000b7373682d6564323535313900000020bb432bd7b0e6b359540643073b3d7be7123c7ea129\
             ab98d156826acea7161c25",
            "C55D8E97574D51F413F2A65E0B3ADD45E10F2AA6",
        ),
        (
            "000000077373682d727361000000030100010000008100bd02eea0048df183a3fff77bd27cb8b3f4\
             b8b4c3e940769a753903754e1de5faa82614f5a9603380cc42835ebfb8ea8536a4e2de1dc2c6d70c\
             482f93e4f6bc22fa153db526ac6a6c5fb2982ef98d60b2c0d03c455abcc4e0bbb8214cebdcb33529\
             98bf32092a1c9909989445953e9be4f55f999278afdb5d2e3319e3dd9553c9",
            "F8D00FB684F5B2BDC1C23B8ED22DAB52385A63EC",
        ),
    ];

    #[test]
    fn grips_match_libgcrypt() {
        for (blob, want) in VECTORS {
            assert_eq!(grip(&hex(blob)).as_deref(), Some(want));
        }
    }

    #[test]
    fn curve_constants_decode() {
        for curve in [&P256, &P384, &P521, &ED25519] {
            for hex in [curve.p, curve.a, curve.b, curve.g, curve.n] {
                assert_eq!(hex.len() % 2, 0);
                assert!(hex.len() / 2 <= PARAM_LEN);
                assert!(
                    hex.bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                );
                assert!(
                    !hex.starts_with("00"),
                    "libgcrypt drops leading zeros"
                );
            }
        }
    }

    fn string(value: &[u8]) -> Vec<u8> {
        let mut out = u32::try_from(value.len())
            .unwrap()
            .to_be_bytes()
            .to_vec();
        out.extend_from_slice(value);
        out
    }

    #[test]
    fn other_types_and_malformed_blobs() {
        let p256 = hex(VECTORS[0].0);
        let mut trailing = p256.clone();
        trailing.push(0);
        assert_eq!(grip(&trailing), None, "trailing bytes");
        assert_eq!(grip(&p256[..p256.len() - 1]), None, "truncated");
        assert_eq!(grip(&p256[..2]), None, "short length");

        let mut wrong_curve = string(b"ecdsa-sha2-nistp256");
        wrong_curve.extend(string(b"nistp384"));
        wrong_curve.extend(string(&[4; 65]));
        assert_eq!(grip(&wrong_curve), None);

        let mut short_ed = string(b"ssh-ed25519");
        short_ed.extend(string(&[1; 31]));
        assert_eq!(grip(&short_ed), None);

        for kind in [
            &b"sk-ecdsa-sha2-nistp256@openssh.com"[..],
            b"sk-ssh-ed25519@openssh.com",
            b"ssh-dss",
            b"ssh-ed25519-cert-v01@openssh.com",
        ] {
            let mut blob = string(kind);
            blob.extend(string(&[1; 32]));
            assert_eq!(grip(&blob), None);
        }

        let mut huge = string(b"ssh-ed25519");
        huge.extend(u32::MAX.to_be_bytes());
        assert_eq!(grip(&huge), None);
    }
}
