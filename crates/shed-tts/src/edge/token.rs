//! Microsoft's `Sec-MS-GEC` v2 token, ported from `edge_tts/drm.py`.

pub const WIN_EPOCH: u64 = 11_644_473_600;
pub const TRUSTED_CLIENT_TOKEN: &str = "6A5AA1D4EAFF4E9FB37E23D68491D6F4";

const INITIAL: [u32; 8] = [
    0x6A09E667, 0xBB67AE85, 0x3C6EF372, 0xA54FF53A, 0x510E527F, 0x9B05688C, 0x1F83D9AB, 0x5BE0CD19,
];
const STATE: [u32; 8] = [
    0xFD9FBEA2, 0x91243CE7, 0xBE499094, 0xCD2E1E0A, 0x6C006F49, 0x04BD35AB, 0xFEB0A7E4, 0x03EFFBD2,
];
const SCHEDULE: [u32; 14] = [
    0xEB24BF9E, 0x1558691F, 0xA0C09EE2, 0x0CFA32BA, 0xA622EE8C, 0xD1DD9491, 0xC0DD25A0, 0xF9E70AB6,
    0xF0C31573, 0x7058CE4E, 0x7188E606, 0x00E5AB33, 0xD258B060, 0x72766564,
];
const ROUND_CONSTANTS: [u32; 64] = [
    0x428A2F98, 0x71374491, 0xB5C0FBCF, 0xE9B5DBA5, 0x3956C25B, 0x59F111F1, 0x923F82A4, 0xAB1C5ED5,
    0xD807AA98, 0x12835B01, 0x243185BE, 0x550C7DC3, 0x72BE5D74, 0x80DEB1FE, 0x9BDC06A7, 0xC19BF174,
    0xE49B69C1, 0xEFBE4786, 0x0FC19DC6, 0x240CA1CC, 0x2DE92C6F, 0x4A7484AA, 0x5CB0A9DC, 0x76F988DA,
    0x983E5152, 0xA831C66D, 0xB00327C8, 0xBF597FC7, 0xC6E00BF3, 0xD5A79147, 0x06CA6351, 0x14292967,
    0x27B70A85, 0x2E1B2138, 0x4D2C6DFC, 0x53380D13, 0x650A7354, 0x766A0ABB, 0x81C2C92E, 0x92722C85,
    0xA2BFE8A1, 0xA81A664B, 0xC24B8B70, 0xC76C51A3, 0xD192E819, 0xD6990624, 0xF40E3585, 0x106AA070,
    0x19A4C116, 0x1E376C08, 0x2748774C, 0x34B0BCB5, 0x391C0CB3, 0x4ED8AA4A, 0x5B9CCA4F, 0x682E6FF3,
    0x748F82EE, 0x78A5636F, 0x84C87814, 0x8CC70208, 0x90BEFFFA, 0xA4506CEB, 0xBEF9A3F7, 0xC67178F2,
];
const ADJUSTMENT: u32 = 0xC9DC06A7;
const ROUND_CONSTANTS_WITH_ADJUSTMENT: [u32; 64] = {
    let mut constants = ROUND_CONSTANTS;
    constants[14] = ADJUSTMENT;
    constants
};
const SIGMA0_ADJUSTMENT: u32 = 0x059C0B80;
const SIGMA1_ADJUSTMENT: u32 = 0x000B92C0;
const CS64_COEFFICIENTS: [(u32, u32); 14] = [
    (0xE82E91B1, 0xB32700D0),
    (0x44DE24C6, 0x88DFF51D),
    (0x3BEB65BC, 0x29514038),
    (0xC89C5933, 0xB328CBDF),
    (0x8D1EC211, 0xD405B4D5),
    (0x314EF5D5, 0x26E55F3C),
    (0xE92491B1, 0x607801C6),
    (0xF0A5B9D5, 0x82B2C1FB),
    (0x06064CF3, 0xFA51A3DA),
    (0xDA79FA60, 0x207CC464),
    (0xBED20560, 0x3C3C74F3),
    (0x89F9C9F8, 0xD2D14B61),
    (0x35FA38C6, 0xBB04A2C1),
    (0xCB49E3C6, 0xC5626167),
];
const CS64_FACTOR: u32 = 0x82893933;
const CS64_ADJUSTMENT0: u32 = 0xF2F90B1A;
const CS64_ADJUSTMENT1: u32 = 0x0B1A0000;

fn rol16(value: u32) -> u32 {
    value.rotate_left(16)
}

fn words_le4_even(data: &[u8]) -> Vec<u32> {
    let mut padded = data.to_vec();
    while !padded.len().is_multiple_of(4) {
        padded.push(0);
    }
    let mut words: Vec<u32> = padded
        .chunks(4)
        .map(|word| u32::from_le_bytes([word[0], word[1], word[2], word[3]]))
        .collect();
    if !words.len().is_multiple_of(2) {
        words.push(0);
    }
    words
}

fn sigma0(value: u32) -> u32 {
    (value >> 7) ^ (value << 25) ^ (value >> 18) ^ (value << 14) ^ (value >> 3)
}

fn sigma1(value: u32) -> u32 {
    (value >> 17) ^ (value << 15) ^ (value >> 19) ^ (value << 13) ^ (value >> 10)
}

// The source transcribes SHA-256's rounds in an unrolled, register-rotating
// form; keeping that shape byte-for-byte is worth more than splitting the port.
#[allow(clippy::too_many_lines)]
fn sha256_rounds(state: [u32; 8], words: &[u32], first_round: usize) -> [u32; 8] {
    let constants = if first_round == 14 {
        ROUND_CONSTANTS_WITH_ADJUSTMENT
    } else {
        ROUND_CONSTANTS
    };
    let aligned = (first_round.div_ceil(8) * 8).min(64);
    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = state;
    for index in first_round..aligned {
        let rot_e = (e as u64) << 32 | e as u64;
        let rot_a = (a as u64) << 32 | a as u64;
        let t1 = (h as u64)
            + (((rot_e >> 6) ^ (rot_e >> 11) ^ (rot_e >> 25)) & 0xFFFF_FFFF)
            + (g ^ (e & (f ^ g))) as u64
            + constants[index] as u64
            + words[index] as u64;
        let t2 = (((rot_a >> 2) ^ (rot_a >> 13) ^ (rot_a >> 22)) & 0xFFFF_FFFF)
            + ((a & b) | (c & (a | b))) as u64;
        let next_a = (t1 + t2) as u32;
        let next_d_plus = d.wrapping_add(t1 as u32);
        let old_a = a;
        let old_b = b;
        let old_c = c;
        let old_e = e;
        let old_f = f;
        let old_g = g;
        d = old_c;
        c = old_b;
        b = old_a;
        a = next_a;
        e = next_d_plus;
        f = old_e;
        g = old_f;
        h = old_g;
    }
    let mut index = aligned;
    while index < 64 {
        let rot_e = (e as u64) << 32 | e as u64;
        let rot_a = (a as u64) << 32 | a as u64;
        let t1 = (h as u64)
            + (((rot_e >> 6) ^ (rot_e >> 11) ^ (rot_e >> 25)) & 0xFFFF_FFFF)
            + (g ^ (e & (f ^ g))) as u64
            + constants[index] as u64
            + words[index] as u64;
        d = d.wrapping_add(t1 as u32);
        h = (t1 as u32)
            .wrapping_add((((rot_a >> 2) ^ (rot_a >> 13) ^ (rot_a >> 22)) & 0xFFFF_FFFF) as u32)
            .wrapping_add((a & b) | (c & (a | b)));

        let rot_e = (d as u64) << 32 | d as u64;
        let rot_a = (h as u64) << 32 | h as u64;
        let t1 = (g as u64)
            + (((rot_e >> 6) ^ (rot_e >> 11) ^ (rot_e >> 25)) & 0xFFFF_FFFF)
            + (f ^ (d & (e ^ f))) as u64
            + constants[index + 1] as u64
            + words[index + 1] as u64;
        c = c.wrapping_add(t1 as u32);
        g = (t1 as u32)
            .wrapping_add((((rot_a >> 2) ^ (rot_a >> 13) ^ (rot_a >> 22)) & 0xFFFF_FFFF) as u32)
            .wrapping_add((h & a) | (b & (h | a)));

        let rot_e = (c as u64) << 32 | c as u64;
        let rot_a = (g as u64) << 32 | g as u64;
        let t1 = (f as u64)
            + (((rot_e >> 6) ^ (rot_e >> 11) ^ (rot_e >> 25)) & 0xFFFF_FFFF)
            + (e ^ (c & (d ^ e))) as u64
            + constants[index + 2] as u64
            + words[index + 2] as u64;
        b = b.wrapping_add(t1 as u32);
        f = (t1 as u32)
            .wrapping_add((((rot_a >> 2) ^ (rot_a >> 13) ^ (rot_a >> 22)) & 0xFFFF_FFFF) as u32)
            .wrapping_add((g & h) | (a & (g | h)));

        let rot_e = (b as u64) << 32 | b as u64;
        let rot_a = (f as u64) << 32 | f as u64;
        let t1 = (e as u64)
            + (((rot_e >> 6) ^ (rot_e >> 11) ^ (rot_e >> 25)) & 0xFFFF_FFFF)
            + (d ^ (b & (c ^ d))) as u64
            + constants[index + 3] as u64
            + words[index + 3] as u64;
        a = a.wrapping_add(t1 as u32);
        e = (t1 as u32)
            .wrapping_add((((rot_a >> 2) ^ (rot_a >> 13) ^ (rot_a >> 22)) & 0xFFFF_FFFF) as u32)
            .wrapping_add((f & g) | (h & (f | g)));

        let rot_e = (a as u64) << 32 | a as u64;
        let rot_a = (e as u64) << 32 | e as u64;
        let t1 = (d as u64)
            + (((rot_e >> 6) ^ (rot_e >> 11) ^ (rot_e >> 25)) & 0xFFFF_FFFF)
            + (c ^ (a & (b ^ c))) as u64
            + constants[index + 4] as u64
            + words[index + 4] as u64;
        h = h.wrapping_add(t1 as u32);
        d = (t1 as u32)
            .wrapping_add((((rot_a >> 2) ^ (rot_a >> 13) ^ (rot_a >> 22)) & 0xFFFF_FFFF) as u32)
            .wrapping_add((e & f) | (g & (e | f)));

        let rot_e = (h as u64) << 32 | h as u64;
        let rot_a = (d as u64) << 32 | d as u64;
        let t1 = (c as u64)
            + (((rot_e >> 6) ^ (rot_e >> 11) ^ (rot_e >> 25)) & 0xFFFF_FFFF)
            + (b ^ (h & (a ^ b))) as u64
            + constants[index + 5] as u64
            + words[index + 5] as u64;
        g = g.wrapping_add(t1 as u32);
        c = (t1 as u32)
            .wrapping_add((((rot_a >> 2) ^ (rot_a >> 13) ^ (rot_a >> 22)) & 0xFFFF_FFFF) as u32)
            .wrapping_add((d & e) | (f & (d | e)));

        let rot_e = (g as u64) << 32 | g as u64;
        let rot_a = (c as u64) << 32 | c as u64;
        let t1 = (b as u64)
            + (((rot_e >> 6) ^ (rot_e >> 11) ^ (rot_e >> 25)) & 0xFFFF_FFFF)
            + (a ^ (g & (h ^ a))) as u64
            + constants[index + 6] as u64
            + words[index + 6] as u64;
        f = f.wrapping_add(t1 as u32);
        b = (t1 as u32)
            .wrapping_add((((rot_a >> 2) ^ (rot_a >> 13) ^ (rot_a >> 22)) & 0xFFFF_FFFF) as u32)
            .wrapping_add((c & d) | (e & (c | d)));

        let rot_e = (f as u64) << 32 | f as u64;
        let rot_a = (b as u64) << 32 | b as u64;
        let t1 = (a as u64)
            + (((rot_e >> 6) ^ (rot_e >> 11) ^ (rot_e >> 25)) & 0xFFFF_FFFF)
            + (h ^ (f & (g ^ h))) as u64
            + constants[index + 7] as u64
            + words[index + 7] as u64;
        e = e.wrapping_add(t1 as u32);
        a = (t1 as u32)
            .wrapping_add((((rot_a >> 2) ^ (rot_a >> 13) ^ (rot_a >> 22)) & 0xFFFF_FFFF) as u32)
            .wrapping_add((b & c) | (d & (b | c)));
        index += 8;
    }
    [a, b, c, d, e, f, g, h]
}

fn expand_sha256_schedule(words: &mut Vec<u32>, first_word: usize) {
    for index in first_word..64 {
        let x = words[index - 2];
        let y = words[index - 15];
        words.push(
            sigma1(x)
                .wrapping_add(words[index - 7])
                .wrapping_add(sigma0(y))
                .wrapping_add(words[index - 16]),
        );
    }
}

fn sha256_init(salt: &[u8]) -> [u32; 8] {
    let mut words = vec![0u32; 14];
    words.push(u32::from_be_bytes([0, salt[0], salt[1], salt[2]]));
    words.push(u32::from_be_bytes([salt[3], salt[4], salt[5], salt[6]]));
    for index in 16..30 {
        let mut value = SCHEDULE[index - 16];
        if index - 2 >= 14 {
            value = value.wrapping_add(if index == 16 {
                sigma1(words[index - 2]) ^ SIGMA1_ADJUSTMENT
            } else {
                sigma1(words[index - 2])
            });
        }
        if index - 7 >= 14 {
            value = value.wrapping_add(words[index - 7]);
        }
        if index - 15 >= 14 {
            value = value.wrapping_add(if index == 29 {
                sigma0(words[index - 15]) ^ SIGMA0_ADJUSTMENT
            } else {
                sigma0(words[index - 15])
            });
        }
        words.push(value);
    }
    words.push(
        sigma1(words[28])
            .wrapping_add(words[23])
            .wrapping_add(sigma0(words[15]))
            .wrapping_add(words[14])
            .wrapping_add(ADJUSTMENT)
            .wrapping_sub(ROUND_CONSTANTS[14]),
    );
    expand_sha256_schedule(&mut words, 31);
    add_state(INITIAL, sha256_rounds(STATE, &words, 14))
}

fn sha256_digest(data: &[u8]) -> [u8; 32] {
    let length = 57 + data.len();
    let mut padded = data[7..].to_vec();
    padded.push(0x80);
    let zeros = ((55i64 - length as i64).rem_euclid(64)) as usize;
    padded.extend(std::iter::repeat_n(0, zeros));
    padded.extend_from_slice(&((length as u64) * 8).to_be_bytes());

    let mut state = sha256_init(&data[..7]);
    for block in padded.chunks(64) {
        let mut words: Vec<u32> = block
            .chunks(4)
            .map(|word| u32::from_be_bytes([word[0], word[1], word[2], word[3]]))
            .collect();
        expand_sha256_schedule(&mut words, 16);
        state = add_state(state, sha256_rounds(state, &words, 0));
    }

    let mut digest = [0u8; 32];
    for (index, word) in state.into_iter().enumerate() {
        digest[index * 4..index * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    digest
}

#[allow(clippy::too_many_lines)]
fn cs64_digest(data: &[u8], digest: &[u8]) -> (u32, u32) {
    let key_a = u32::from_le_bytes([digest[0], digest[1], digest[2], digest[3]]) | 1;
    let key_b = u32::from_le_bytes([digest[4], digest[5], digest[6], digest[7]]) | 1;
    let factors = [
        key_a.wrapping_mul(CS64_FACTOR),
        key_b.wrapping_mul(CS64_FACTOR),
    ];
    let mut terms: Vec<u32> = CS64_COEFFICIENTS
        .iter()
        .enumerate()
        .map(|(index, (coefficient, _))| coefficient.wrapping_mul(factors[index % 2]))
        .collect();
    let mut offsets: Vec<u32> = CS64_COEFFICIENTS
        .iter()
        .map(|(_, offset)| *offset)
        .collect();

    let mut input = vec![0u8];
    input.extend_from_slice(data);
    for (index, word) in words_le4_even(&input).into_iter().enumerate() {
        let key = if index % 2 == 0 { key_a } else { key_b };
        let mut term = word.wrapping_mul(key);
        let mut offset = rol16(word).wrapping_mul(if index % 2 == 0 {
            0xEF0569FB
        } else {
            0xC31713DB
        });
        if index == 0 {
            term = term.wrapping_add(CS64_ADJUSTMENT0.wrapping_mul(factors[0]));
            offset = offset.wrapping_add(CS64_ADJUSTMENT1);
        }
        terms.push(term);
        offsets.push(offset);
    }

    let (mut swap_acc, mut swap_last, mut state, mut acc) = (0u32, 0u32, 0u32, 0u32);
    let mut index = 0;
    while index + 1 < terms.len() {
        let (x, y) = (terms[index], terms[index + 1]);
        let t = rol16(offsets[index].wrapping_add(x));
        let q = t.wrapping_mul(0x76F50F34);
        swap_acc = swap_acc.wrapping_add(rol16(q).wrapping_mul(0xC3EFEA97).wrapping_add(q));

        let t = rol16(offsets[index + 1].wrapping_add(y));
        let q = t.wrapping_mul(0x1881CE3C);
        swap_last = rol16(q).wrapping_mul(0x35BD1EC9).wrapping_add(q);
        swap_acc = swap_acc.wrapping_add(swap_last);

        state = state.wrapping_mul(key_a).wrapping_add(x);
        for constant in [0xCF98B111, 0x87085B9F, 0x12CEB96D, 0x257E1D83] {
            state = rol16(state).wrapping_mul(constant);
        }
        acc = acc.wrapping_add(state);

        let mut t = state.wrapping_mul(key_b).wrapping_add(y);
        t = rol16(t).wrapping_mul(0xA27416F5);
        t = rol16(t).wrapping_mul(0xD38396FF);
        state = rol16(rol16(t).wrapping_mul(0x7C932B89)).wrapping_mul(0xBFA49F69);
        acc = acc.wrapping_add(state);
        index += 2;
    }
    (swap_last ^ state, swap_acc ^ acc)
}

fn add_state(left: [u32; 8], right: [u32; 8]) -> [u32; 8] {
    std::array::from_fn(|index| left[index].wrapping_add(right[index]))
}

fn hex_upper(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02X}")).collect()
}

pub fn generate_sec_ms_gec_v2(unix_timestamp: u64) -> String {
    let mut ticks = unix_timestamp.saturating_add(WIN_EPOCH);
    ticks -= ticks % 300;
    ticks = ticks.saturating_mul(10_000_000);
    let data = format!("{ticks}{TRUSTED_CLIENT_TOKEN}").into_bytes();
    let digest = sha256_digest(&data);
    let cs64 = cs64_digest(&data, &digest);
    let mut cs64_bytes = [0u8; 8];
    cs64_bytes[..4].copy_from_slice(&cs64.0.to_le_bytes());
    cs64_bytes[4..].copy_from_slice(&cs64.1.to_le_bytes());
    format!("{}-{}", hex_upper(&cs64_bytes), hex_upper(&digest))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_matches_edge_tts_v2_fixtures() {
        assert_eq!(
            generate_sec_ms_gec_v2(0),
            "52BC7A17B50DFEC9-28C4394775C8751CD2F6859C030C06DB1489ACAB3B3A7651831FC26895177ED6"
        );
        assert_eq!(
            generate_sec_ms_gec_v2(1_700_000_000),
            "2CD23A2CA0B2595A-F3C846C370E05F9CC83ACC5F995C5F5D87A4D0F14CE8936A0F902E64099E38A2"
        );
        assert_eq!(
            generate_sec_ms_gec_v2(1_797_860_000),
            "40049B884BDEA8EC-D25CC6CB8586364ADEBC4471E949ABB3323689593838FD2806D8ACBD23BE3375"
        );
    }
}
