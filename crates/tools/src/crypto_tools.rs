//! 安全与加密类工具：Hash、HMAC、JWT、对称加解密（AES / DES ECB + PKCS7）与 RSA-OAEP。
//! 语义对齐参考实现 `core-hash.ts`、`core-legacy.ts`、`core-crypto.ts`、`core-rsa.ts`。
//!
//! RSA 密钥生成与 4096 位运算放在后台线程，界面通过 mpsc 通道取回结果，不阻塞 UI。

use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::Duration;

use cipher::{Block, BlockDecryptMut, BlockEncryptMut, KeyInit};
use cpui::Ui;
use hmac::{Hmac, Mac};
use md5::{Digest, Md5};
use regex::Regex;
use rsa::pkcs8::{DecodePrivateKey, DecodePublicKey, EncodePrivateKey, EncodePublicKey, LineEnding};
use rsa::{Oaep, RsaPrivateKey, RsaPublicKey};
use serde_json::Value;
use sha1::Sha1;
use sha2::{Sha256, Sha384, Sha512};

use crate::ui_kit::{self, Snapshot, TextState};
use crate::util::{
    base64_decode, base64_encode, bytes_to_hex, base64url_decode, base64url_encode, hex_to_bytes,
    json_pretty, now_unix_millis,
};

#[derive(Default)]
pub struct State {
    /// choice: 0 MD5，1 SHA-256。
    pub hash: TextState,
    /// choice: 0 SHA-1，1 SHA-256，2 SHA-384，3 SHA-512；输入格式 `secret --- message`。
    pub hmac: TextState,
    /// choice: 0 解析 token，1 用 HS256 签发；param: 签名密钥。
    pub jwt: TextState,
    pub crypto: CryptoState,
    pub rsa: RsaState,
}

/// 对称加解密面板状态。
pub struct CryptoState {
    pub input: String,
    pub key: String,
    pub output: String,
    pub extra: String,
    pub error: Option<String>,
    /// choice: 0 加密，1 解密。
    pub mode: usize,
    /// choice: 0 AES，1 DES。
    pub algorithm: usize,
    /// AES 密钥长度：false 128 位，true 256 位。
    pub aes256: bool,
    /// 是否自动调整 key（不足右补 0x00，超出截断）。
    pub auto_adjust: bool,
    /// 输出 / 手动输入格式：0 Base64，1 Hex。
    pub format: usize,
    /// 解密时自动识别 Base64 / Hex。
    pub auto_format: bool,
}

impl Default for CryptoState {
    fn default() -> Self {
        Self {
            input: String::new(),
            key: String::new(),
            output: String::new(),
            extra: String::new(),
            error: None,
            mode: 0,
            algorithm: 0,
            aes256: false,
            auto_adjust: true,
            format: 0,
            auto_format: true,
        }
    }
}

/// RSA 面板状态，含后台密钥生成任务。
#[derive(Default)]
pub struct RsaState {
    pub public_key: String,
    pub private_key: String,
    pub plain: String,
    pub cipher: String,
    pub output: String,
    pub extra: String,
    pub error: Option<String>,
    /// choice: 0 Base64，1 Hex。
    pub format: usize,
    /// choice: 0 2048 位，1 4096 位。
    pub bits: usize,
    pub generating: bool,
    /// 后台密钥生成任务的结果通道。
    pub job: Option<Receiver<Result<(String, String), String>>>,
}

// ===================== Hash =====================

/// 计算文本摘要：`md5` / `sha256`。
pub fn hash_hex(text: &str, algorithm: &str) -> Result<String, String> {
    match algorithm.to_lowercase().as_str() {
        "md5" => {
            let mut hasher = Md5::new();
            hasher.update(text.as_bytes());
            Ok(bytes_to_hex(&hasher.finalize()))
        }
        "sha256" | "sha-256" => {
            let mut hasher = Sha256::new();
            hasher.update(text.as_bytes());
            Ok(bytes_to_hex(&hasher.finalize()))
        }
        other => Err(format!("不支持的算法：{other}")),
    }
}

// ===================== HMAC =====================

/// HMAC 摘要（十六进制小写）。
pub fn hmac_hex(secret: &str, message: &str, algorithm: &str) -> Result<String, String> {
    type HmacSha1 = Hmac<Sha1>;
    type HmacSha256 = Hmac<Sha256>;
    type HmacSha384 = Hmac<Sha384>;
    type HmacSha512 = Hmac<Sha512>;

    let hex = match algorithm.to_uppercase().as_str() {
        "SHA-1" => {
            let mut mac = <HmacSha1 as Mac>::new_from_slice(secret.as_bytes())
                .map_err(|_| "HMAC 密钥不可用".to_string())?;
            mac.update(message.as_bytes());
            bytes_to_hex(&mac.finalize().into_bytes())
        }
        "SHA-256" => {
            let mut mac = <HmacSha256 as Mac>::new_from_slice(secret.as_bytes())
                .map_err(|_| "HMAC 密钥不可用".to_string())?;
            mac.update(message.as_bytes());
            bytes_to_hex(&mac.finalize().into_bytes())
        }
        "SHA-384" => {
            let mut mac = <HmacSha384 as Mac>::new_from_slice(secret.as_bytes())
                .map_err(|_| "HMAC 密钥不可用".to_string())?;
            mac.update(message.as_bytes());
            bytes_to_hex(&mac.finalize().into_bytes())
        }
        "SHA-512" => {
            let mut mac = <HmacSha512 as Mac>::new_from_slice(secret.as_bytes())
                .map_err(|_| "HMAC 密钥不可用".to_string())?;
            mac.update(message.as_bytes());
            bytes_to_hex(&mac.finalize().into_bytes())
        }
        other => return Err(format!("不支持的算法：{other}")),
    };
    Ok(hex)
}

// ===================== JWT =====================

/// JWT 解析结果。
pub struct DecodedJwt {
    pub header: String,
    pub payload: String,
    pub signature: String,
    pub warnings: Vec<String>,
}

/// 解析 JWT 的 header / payload / signature，并提示 exp 过期风险。
pub fn decode_jwt(token: &str, now_unix_seconds: i64) -> Result<DecodedJwt, String> {
    let parts: Vec<&str> = token.trim().split('.').collect();
    if parts.len() != 3 {
        return Err("JWT 必须由 header.payload.signature 三段组成".to_string());
    }
    let header_text = String::from_utf8(base64url_decode(parts[0])?)
        .map_err(|_| "JWT header 不是合法的 UTF-8".to_string())?;
    let payload_text = String::from_utf8(base64url_decode(parts[1])?)
        .map_err(|_| "JWT payload 不是合法的 UTF-8".to_string())?;
    let header: Value =
        serde_json::from_str(&header_text).map_err(|error| format!("header 解析失败：{error}"))?;
    let payload: Value =
        serde_json::from_str(&payload_text).map_err(|error| format!("payload 解析失败：{error}"))?;

    let mut warnings = Vec::new();
    if let Some(exp) = payload.get("exp").and_then(Value::as_f64)
        && (exp as i64) < now_unix_seconds
    {
        warnings.push("exp 已过期".to_string());
    }

    Ok(DecodedJwt {
        header: json_pretty(&header, "  "),
        payload: json_pretty(&payload, "  "),
        signature: parts[2].to_string(),
        warnings,
    })
}

/// 用 HS256 签发 JWT，返回完整 token。
pub fn sign_jwt_hs256(payload_text: &str, secret: &str) -> Result<String, String> {
    let payload: Value = serde_json::from_str(payload_text)
        .map_err(|error| format!("payload 不是合法 JSON：{error}"))?;
    let header = serde_json::json!({"alg": "HS256", "typ": "JWT"});
    let header_part = base64url_encode(header.to_string().as_bytes());
    let payload_part = base64url_encode(payload.to_string().as_bytes());
    let signing_input = format!("{header_part}.{payload_part}");
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(secret.as_bytes())
        .map_err(|_| "HMAC 密钥不可用".to_string())?;
    mac.update(signing_input.as_bytes());
    let signature = base64url_encode(&mac.finalize().into_bytes());
    Ok(format!("{signing_input}.{signature}"))
}

// ===================== 对称加解密 =====================

/// 加密算法。
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SymmetricAlgorithm {
    Aes128,
    Aes256,
    Des,
}

impl SymmetricAlgorithm {
    pub fn block_size(self) -> usize {
        match self {
            Self::Aes128 | Self::Aes256 => 16,
            Self::Des => 8,
        }
    }

    pub fn key_size(self) -> usize {
        match self {
            Self::Aes128 => 16,
            Self::Aes256 => 32,
            Self::Des => 8,
        }
    }
}

/// PKCS7 填充。
pub fn pkcs7_pad(bytes: &[u8], block_size: usize) -> Vec<u8> {
    let pad = block_size - (bytes.len() % block_size);
    let mut out = bytes.to_vec();
    out.extend(std::iter::repeat_n(pad as u8, pad));
    out
}

/// PKCS7 去填充，校验非法填充。
pub fn pkcs7_unpad(bytes: &[u8], block_size: usize) -> Result<Vec<u8>, String> {
    if bytes.is_empty() || bytes.len() % block_size != 0 {
        return Err("非法密文长度（非整块）".to_string());
    }
    let pad = *bytes.last().expect("非空") as usize;
    if pad == 0 || pad > block_size {
        return Err("PKCS7 填充不合法".to_string());
    }
    if bytes[bytes.len() - pad..].iter().any(|byte| *byte as usize != pad) {
        return Err("PKCS7 填充不合法".to_string());
    }
    Ok(bytes[..bytes.len() - pad].to_vec())
}

/// 按目标长度调整 key：不足右补 0x00，超出截断；严格模式要求长度完全一致。
pub fn adjust_key(key_text: &str, target_length: usize, auto_adjust: bool) -> Result<Vec<u8>, String> {
    let raw = key_text.as_bytes();
    if !auto_adjust {
        if raw.len() != target_length {
            return Err(format!("key 长度必须为 {target_length} 字节（UTF-8）"));
        }
        return Ok(raw.to_vec());
    }
    let mut adjusted = vec![0u8; target_length];
    let copy_len = raw.len().min(target_length);
    adjusted[..copy_len].copy_from_slice(&raw[..copy_len]);
    Ok(adjusted)
}

fn encrypt_ecb(algorithm: SymmetricAlgorithm, key: &[u8], data: &[u8]) -> Result<Vec<u8>, String> {
    let block_size = algorithm.block_size();
    if data.len() % block_size != 0 {
        return Err("待加密数据长度不是整块".to_string());
    }
    let mut out = Vec::with_capacity(data.len());
    match algorithm {
        SymmetricAlgorithm::Aes128 => {
            let mut cipher = aes::Aes128::new_from_slice(key).map_err(|_| "AES key 长度无效".to_string())?;
            for chunk in data.chunks(block_size) {
                let mut block = Block::<aes::Aes128>::clone_from_slice(chunk);
                cipher.encrypt_block_mut(&mut block);
                out.extend_from_slice(&block);
            }
        }
        SymmetricAlgorithm::Aes256 => {
            let mut cipher = aes::Aes256::new_from_slice(key).map_err(|_| "AES key 长度无效".to_string())?;
            for chunk in data.chunks(block_size) {
                let mut block = Block::<aes::Aes256>::clone_from_slice(chunk);
                cipher.encrypt_block_mut(&mut block);
                out.extend_from_slice(&block);
            }
        }
        SymmetricAlgorithm::Des => {
            let mut cipher = des::Des::new_from_slice(key).map_err(|_| "DES key 长度无效".to_string())?;
            for chunk in data.chunks(block_size) {
                let mut block = Block::<des::Des>::clone_from_slice(chunk);
                cipher.encrypt_block_mut(&mut block);
                out.extend_from_slice(&block);
            }
        }
    }
    Ok(out)
}

fn decrypt_ecb(algorithm: SymmetricAlgorithm, key: &[u8], data: &[u8]) -> Result<Vec<u8>, String> {
    let block_size = algorithm.block_size();
    if data.len() % block_size != 0 {
        return Err("非法密文长度（非整块）".to_string());
    }
    let mut out = Vec::with_capacity(data.len());
    match algorithm {
        SymmetricAlgorithm::Aes128 => {
            let mut cipher = aes::Aes128::new_from_slice(key).map_err(|_| "AES key 长度无效".to_string())?;
            for chunk in data.chunks(block_size) {
                let mut block = Block::<aes::Aes128>::clone_from_slice(chunk);
                cipher.decrypt_block_mut(&mut block);
                out.extend_from_slice(&block);
            }
        }
        SymmetricAlgorithm::Aes256 => {
            let mut cipher = aes::Aes256::new_from_slice(key).map_err(|_| "AES key 长度无效".to_string())?;
            for chunk in data.chunks(block_size) {
                let mut block = Block::<aes::Aes256>::clone_from_slice(chunk);
                cipher.decrypt_block_mut(&mut block);
                out.extend_from_slice(&block);
            }
        }
        SymmetricAlgorithm::Des => {
            let mut cipher = des::Des::new_from_slice(key).map_err(|_| "DES key 长度无效".to_string())?;
            for chunk in data.chunks(block_size) {
                let mut block = Block::<des::Des>::clone_from_slice(chunk);
                cipher.decrypt_block_mut(&mut block);
                out.extend_from_slice(&block);
            }
        }
    }
    Ok(out)
}

/// 自动识别密文格式：偶数长度纯十六进制视为 Hex，否则 Base64。
pub fn detect_cipher_format(text: &str) -> bool {
    let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.is_empty() {
        return false;
    }
    compact.len() % 2 == 0 && compact.chars().all(|c| c.is_ascii_hexdigit())
}

/// AES / DES ECB + PKCS7 加密。
pub fn encrypt_symmetric(
    algorithm: SymmetricAlgorithm,
    plain_text: &str,
    key_text: &str,
    auto_adjust: bool,
    output_hex: bool,
) -> Result<(String, String), String> {
    let key = adjust_key(key_text, algorithm.key_size(), auto_adjust)?;
    let padded = pkcs7_pad(plain_text.as_bytes(), algorithm.block_size());
    let encrypted = encrypt_ecb(algorithm, &key, &padded)?;
    let output = if output_hex {
        bytes_to_hex(&encrypted)
    } else {
        base64_encode(&encrypted)
    };
    let extra = format!(
        "输入 {} 字节，密文 {} 字节，key {} 字节",
        plain_text.len(),
        encrypted.len(),
        key.len()
    );
    Ok((output, extra))
}

/// AES / DES ECB + PKCS7 解密。
pub fn decrypt_symmetric(
    algorithm: SymmetricAlgorithm,
    cipher_text: &str,
    key_text: &str,
    auto_adjust: bool,
    manual_hex: bool,
    auto_format: bool,
) -> Result<(String, String), String> {
    let key = adjust_key(key_text, algorithm.key_size(), auto_adjust)?;
    let use_hex = if auto_format {
        detect_cipher_format(cipher_text)
    } else {
        manual_hex
    };
    let cipher_bytes = if use_hex {
        hex_to_bytes(cipher_text)?
    } else {
        base64_decode(cipher_text)?
    };
    let decrypted = decrypt_ecb(algorithm, &key, &cipher_bytes)?;
    let unpadded = pkcs7_unpad(&decrypted, algorithm.block_size())?;
    let output = String::from_utf8(unpadded).map_err(|_| "解密结果不是合法的 UTF-8".to_string())?;
    let format_label = if use_hex { "hex" } else { "base64" };
    Ok((
        output,
        format!("密文格式：{format_label}，密钥 {} 字节", key.len()),
    ))
}

// ===================== RSA =====================

fn pem_body(pem: &str, label: &str) -> Result<String, String> {
    let pattern = Regex::new(&format!(
        r"(?s)-----BEGIN {label}-----([\s\S]+?)-----END {label}-----"
    ))
    .expect("PEM 正则");
    let caps = pattern
        .captures(pem)
        .ok_or_else(|| format!("无效的 PEM 格式：缺少 {label}"))?;
    Ok(caps[1].to_string())
}

/// 校验公钥 PEM（先做头尾语法检查，再交给 RSA 解析）。
pub fn validate_public_key_pem(pem: &str) -> Result<(), String> {
    let body = pem_body(pem, "PUBLIC KEY")?;
    base64_decode(&body)?;
    RsaPublicKey::from_public_key_pem(pem.trim())
        .map(|_| ())
        .map_err(|error| format!("公钥解析失败：{error}"))
}

/// 校验私钥 PEM。
pub fn validate_private_key_pem(pem: &str) -> Result<(), String> {
    let body = pem_body(pem, "PRIVATE KEY")?;
    base64_decode(&body)?;
    RsaPrivateKey::from_pkcs8_pem(pem.trim())
        .map(|_| ())
        .map_err(|error| format!("私钥解析失败：{error}"))
}

/// 生成 RSA-OAEP(SHA-256) 密钥对，返回 (公钥 PEM, 私钥 PEM)。
pub fn generate_rsa_key_pair(modulus_bits: usize) -> Result<(String, String), String> {
    let mut rng = rand::rngs::OsRng;
    let private_key = RsaPrivateKey::new(&mut rng, modulus_bits)
        .map_err(|error| format!("生成密钥失败：{error}"))?;
    let public_key = RsaPublicKey::from(&private_key);
    let public_pem = public_key
        .to_public_key_pem(LineEnding::LF)
        .map_err(|error| format!("导出公钥失败：{error}"))?;
    let private_pem = private_key
        .to_pkcs8_pem(LineEnding::LF)
        .map_err(|error| format!("导出私钥失败：{error}"))?
        .to_string();
    Ok((public_pem, private_pem))
}

/// 用公钥做 RSA-OAEP(SHA-256) 加密，输出 Base64 或 Hex。
pub fn encrypt_with_rsa(plain_text: &str, public_key_pem: &str, output_hex: bool) -> Result<String, String> {
    validate_public_key_pem(public_key_pem)?;
    let public_key = RsaPublicKey::from_public_key_pem(public_key_pem.trim())
        .map_err(|error| format!("公钥解析失败：{error}"))?;
    let mut rng = rand::rngs::OsRng;
    let encrypted = public_key
        .encrypt(&mut rng, Oaep::new::<Sha256>(), plain_text.as_bytes())
        .map_err(|error| format!("加密失败：{error}"))?;
    Ok(if output_hex {
        bytes_to_hex(&encrypted)
    } else {
        base64_encode(&encrypted)
    })
}

/// 用私钥解密 Base64 / Hex 密文。
pub fn decrypt_with_rsa(cipher_text: &str, private_key_pem: &str, input_hex: bool) -> Result<String, String> {
    validate_private_key_pem(private_key_pem)?;
    let private_key = RsaPrivateKey::from_pkcs8_pem(private_key_pem.trim())
        .map_err(|error| format!("私钥解析失败：{error}"))?;
    let cipher_bytes = if input_hex {
        hex_to_bytes(cipher_text)?
    } else {
        base64_decode(cipher_text)?
    };
    let decrypted = private_key
        .decrypt(Oaep::new::<Sha256>(), &cipher_bytes)
        .map_err(|error| format!("解密失败：{error}"))?;
    String::from_utf8(decrypted).map_err(|_| "解密结果不是合法的 UTF-8".to_string())
}

// ===================== 界面 =====================

pub fn ui(ui: &mut Ui<'_>, state: &mut State, key: &str) {
    match key {
        "hash" => ui_hash(ui, state),
        "hmac" => ui_hmac(ui, state),
        "jwt" => ui_jwt(ui, state),
        "crypto" => ui_crypto(ui, state),
        "rsa" => ui_rsa(ui, state),
        _ => {}
    }
}

pub fn snapshot(state: &State, key: &str) -> Snapshot {
    match key {
        "hash" => state.hash.snapshot(),
        "hmac" => state.hmac.snapshot(),
        "jwt" => state.jwt.snapshot(),
        "crypto" => Snapshot {
            input: state.crypto.input.clone(),
            output: state.crypto.output.clone(),
            extra: state.crypto.extra.clone(),
        },
        "rsa" => Snapshot {
            input: format!("{}\n{}", state.rsa.plain, state.rsa.cipher),
            output: state.rsa.output.clone(),
            extra: state.rsa.extra.clone(),
        },
        _ => Snapshot::default(),
    }
}

fn ui_hash(ui: &mut Ui<'_>, state: &mut State) {
    let st = &mut state.hash;
    ui_kit::page(ui, "Hash 摘要", |ui| {
        ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
            ui.select(&mut st.choice, &[(0usize, "MD5"), (1, "SHA-256")]);
            if ui.button("计算").primary().clicked() {
                let algorithm = if st.choice == 0 { "md5" } else { "sha256" };
                match hash_hex(&st.input, algorithm) {
                    Ok(output) => st.done(output, format!("算法：{algorithm}")),
                    Err(error) => st.fail(error),
                }
            }
            ui_kit::copy_button(ui, "复制结果", &st.output.clone());
        });
        ui_kit::input_block(ui, "输入", &mut st.input, "输入要计算摘要的文本", 5);
        ui_kit::output_block(ui, "摘要", &mut st.output, 3);
        ui_kit::status(ui, st.error.as_deref(), &st.extra);
    });
}

fn ui_hmac(ui: &mut Ui<'_>, state: &mut State) {
    let st = &mut state.hmac;
    ui_kit::page(ui, "HMAC", |ui| {
        ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
            ui.select(
                &mut st.choice,
                &[(0usize, "SHA-1"), (1, "SHA-256"), (2, "SHA-384"), (3, "SHA-512")],
            );
            if ui.button("计算").primary().clicked() {
                let algorithm = ["SHA-1", "SHA-256", "SHA-384", "SHA-512"][st.choice.min(3)];
                match st.input.split_once("---") {
                    Some((secret, message)) => match hmac_hex(secret.trim(), message.trim(), algorithm) {
                        Ok(output) => st.done(output, format!("算法：{algorithm}")),
                        Err(error) => st.fail(error),
                    },
                    None => st.fail("输入格式应为：secret --- message"),
                }
            }
            ui_kit::copy_button(ui, "复制结果", &st.output.clone());
        });
        ui_kit::input_block(ui, "输入", &mut st.input, "secret --- message", 4);
        ui_kit::output_block(ui, "HMAC", &mut st.output, 3);
        ui_kit::status(ui, st.error.as_deref(), &st.extra);
    });
}

fn ui_jwt(ui: &mut Ui<'_>, state: &mut State) {
    let st = &mut state.jwt;
    ui_kit::page(ui, "JWT", |ui| {
        ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
            ui.select(
                &mut st.choice,
                &[(0usize, "解析 token"), (1, "HS256 签发")],
            );
            if ui.button("执行").primary().clicked() {
                if st.choice == 0 {
                    match decode_jwt(&st.input, now_unix_millis() / 1000) {
                        Ok(decoded) => {
                            let mut output = format!(
                                "Header:\n{}\n\nPayload:\n{}\n\nSignature: {}",
                                decoded.header, decoded.payload, decoded.signature
                            );
                            if !decoded.warnings.is_empty() {
                                output.push_str(&format!("\n\n提示：{}", decoded.warnings.join("；")));
                            }
                            st.done(output, "JWT 结构解析完成");
                        }
                        Err(error) => st.fail(error),
                    }
                } else {
                    match sign_jwt_hs256(&st.input, &st.param) {
                        Ok(token) => st.done(token, "HS256 签名完成"),
                        Err(error) => st.fail(error),
                    }
                }
            }
            ui_kit::copy_button(ui, "复制结果", &st.output.clone());
        });
        if st.choice == 1 {
            ui_kit::input_line(ui, "HS256 密钥", &mut st.param, "secret");
        }
        ui_kit::input_block(
            ui,
            if st.choice == 0 { "JWT token" } else { "payload（JSON）" },
            &mut st.input,
            if st.choice == 0 {
                "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.signature"
            } else {
                "{\"sub\":\"1\",\"exp\":1700000000}"
            },
            5,
        );
        ui_kit::output_block(ui, "结果", &mut st.output, 8);
        ui_kit::status(ui, st.error.as_deref(), &st.extra);
    });
}

fn ui_crypto(ui: &mut Ui<'_>, state: &mut State) {
    let cr = &mut state.crypto;
    ui_kit::page(ui, "对称加解密（AES / DES ECB + PKCS7）", |ui| {
        ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
            ui.select(&mut cr.mode, &[(0usize, "加密"), (1, "解密")]);
            ui.select(&mut cr.algorithm, &[(0usize, "AES"), (1, "DES")]);
            ui.checkbox(&mut cr.aes256, "AES-256");
            ui.checkbox(&mut cr.auto_adjust, "自动调整 key");
            ui.select(&mut cr.format, &[(0usize, "Base64"), (1, "Hex")]);
            if cr.mode == 1 {
                ui.checkbox(&mut cr.auto_format, "自动识别密文格式");
            }
        });
        ui_kit::input_block(ui, "输入", &mut cr.input, "明文或密文", 5);
        ui_kit::input_line(ui, "密钥", &mut cr.key, "16 / 24 / 32 字节（AES）或 8 字节（DES）");
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            if ui.button("执行").primary().clicked() {
                let algorithm = match (cr.algorithm, cr.aes256) {
                    (0, true) => SymmetricAlgorithm::Aes256,
                    (0, false) => SymmetricAlgorithm::Aes128,
                    _ => SymmetricAlgorithm::Des,
                };
                let result = if cr.mode == 0 {
                    encrypt_symmetric(
                        algorithm,
                        &cr.input,
                        &cr.key,
                        cr.auto_adjust,
                        cr.format == 1,
                    )
                } else {
                    decrypt_symmetric(
                        algorithm,
                        &cr.input,
                        &cr.key,
                        cr.auto_adjust,
                        cr.format == 1,
                        cr.auto_format,
                    )
                };
                match result {
                    Ok((output, extra)) => {
                        cr.output = output;
                        cr.extra = extra;
                        cr.error = None;
                    }
                    Err(error) => {
                        cr.output.clear();
                        cr.extra.clear();
                        cr.error = Some(error);
                    }
                }
            }
            ui_kit::copy_button(ui, "复制结果", &cr.output.clone());
            let target = match (cr.algorithm, cr.aes256) {
                (0, true) => 32,
                (0, false) => 16,
                _ => 8,
            };
            ui.badge(format!("目标 key 长度：{target} 字节"));
        });
        ui_kit::output_block(ui, "结果", &mut cr.output, 5);
        ui_kit::status(ui, cr.error.as_deref(), &cr.extra);
    });
}

fn poll_rsa_job(ui: &mut Ui<'_>, rsa: &mut RsaState) {
    let Some(receiver) = rsa.job.as_ref() else { return };
    match receiver.try_recv() {
        Ok(Ok((public_key, private_key))) => {
            rsa.public_key = public_key;
            rsa.private_key = private_key;
            rsa.generating = false;
            rsa.job = None;
            rsa.error = None;
            rsa.extra = "密钥对生成完成".to_string();
        }
        Ok(Err(error)) => {
            rsa.generating = false;
            rsa.job = None;
            rsa.error = Some(error);
        }
        Err(TryRecvError::Empty) => {
            ui.request_repaint_after(Duration::from_millis(80));
        }
        Err(TryRecvError::Disconnected) => {
            rsa.generating = false;
            rsa.job = None;
            rsa.error = Some("密钥生成任务异常终止".to_string());
        }
    }
}

fn ui_rsa(ui: &mut Ui<'_>, state: &mut State) {
    let rsa = &mut state.rsa;
    ui_kit::page(ui, "RSA-OAEP（SHA-256）", |ui| {
        poll_rsa_job(ui, rsa);
        ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
            ui.select(&mut rsa.bits, &[(0usize, "2048 位"), (1, "4096 位")]);
            if ui.button("生成密钥对").primary().clicked() && !rsa.generating {
                let bits = if rsa.bits == 1 { 4096 } else { 2048 };
                let (sender, receiver) = mpsc::channel();
                let waker = ui.waker();
                rsa.job = Some(receiver);
                rsa.generating = true;
                rsa.error = None;
                std::thread::spawn(move || {
                    let result = generate_rsa_key_pair(bits);
                    let _ = sender.send(result);
                    waker.wake();
                });
            }
            if rsa.generating {
                ui.spinner();
                ui.text("正在后台生成密钥对…").text_sm().muted();
            }
            if ui.button("校验公钥").outline().clicked() {
                match validate_public_key_pem(&rsa.public_key) {
                    Ok(()) => {
                        rsa.error = None;
                        rsa.extra = "公钥 PEM 合法".to_string();
                    }
                    Err(error) => rsa.error = Some(error),
                }
            }
            if ui.button("校验私钥").outline().clicked() {
                match validate_private_key_pem(&rsa.private_key) {
                    Ok(()) => {
                        rsa.error = None;
                        rsa.extra = "私钥 PEM 合法".to_string();
                    }
                    Err(error) => rsa.error = Some(error),
                }
            }
            ui_kit::copy_button(ui, "复制公钥", &rsa.public_key.clone());
            ui_kit::copy_button(ui, "复制私钥", &rsa.private_key.clone());
        });
        ui_kit::input_block(ui, "公钥 PEM", &mut rsa.public_key, "-----BEGIN PUBLIC KEY-----", 4);
        ui_kit::input_block(ui, "私钥 PEM", &mut rsa.private_key, "-----BEGIN PRIVATE KEY-----", 4);
        ui_kit::input_block(ui, "明文", &mut rsa.plain, "输入要加密的明文", 3);
        ui_kit::input_block(ui, "密文", &mut rsa.cipher, "输入要解密的 Base64 / Hex 密文", 3);
        ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
            ui.select(&mut rsa.format, &[(0usize, "Base64"), (1, "Hex")]);
            if ui.button("加密").primary().clicked() {
                match encrypt_with_rsa(&rsa.plain, &rsa.public_key, rsa.format == 1) {
                    Ok(output) => {
                        rsa.cipher = output.clone();
                        rsa.output = output;
                        rsa.extra = "OAEP(SHA-256) 加密完成".to_string();
                        rsa.error = None;
                    }
                    Err(error) => rsa.error = Some(error),
                }
            }
            if ui.button("解密").primary().clicked() {
                match decrypt_with_rsa(&rsa.cipher, &rsa.private_key, rsa.format == 1) {
                    Ok(output) => {
                        rsa.output = output;
                        rsa.extra = "OAEP(SHA-256) 解密完成".to_string();
                        rsa.error = None;
                    }
                    Err(error) => rsa.error = Some(error),
                }
            }
            ui_kit::copy_button(ui, "复制结果", &rsa.output.clone());
        });
        ui_kit::output_block(ui, "结果", &mut rsa.output, 4);
        ui_kit::status(ui, rsa.error.as_deref(), &rsa.extra);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_known_vectors() {
        assert_eq!(
            hash_hex("abc", "md5").unwrap(),
            "900150983cd24fb0d6963f7d28e17f72"
        );
        assert_eq!(
            hash_hex("abc", "sha256").unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert!(hash_hex("abc", "sha1").is_err());
    }

    #[test]
    fn hmac_sha256_known_vector() {
        // RFC 4231 test case 2
        assert_eq!(
            hmac_hex("Jefe", "what do ya want for nothing?", "SHA-256").unwrap(),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        assert_eq!(
            hmac_hex("k", "m", "SHA-1").unwrap().len(),
            40
        );
        assert!(hmac_hex("k", "m", "MD5").is_err());
    }

    #[test]
    fn jwt_sign_and_decode() {
        let token = sign_jwt_hs256("{\"sub\":\"1\",\"exp\":1}", "secret").unwrap();
        assert_eq!(token.split('.').count(), 3);
        let decoded = decode_jwt(&token, 100).unwrap();
        assert!(decoded.header.contains("\"alg\": \"HS256\""));
        assert!(decoded.payload.contains("\"sub\": \"1\""));
        assert_eq!(decoded.warnings, vec!["exp 已过期".to_string()]);
        assert!(decode_jwt("a.b", 0).is_err());
    }

    #[test]
    fn jwt_decode_reference_token() {
        // header {"alg":"HS256","typ":"JWT"} / payload {"sub":"1"}
        let token = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxIn0.abc";
        let decoded = decode_jwt(token, 0).unwrap();
        assert!(decoded.header.contains("HS256"));
        assert!(decoded.payload.contains("\"sub\": \"1\""));
        assert_eq!(decoded.signature, "abc");
    }

    #[test]
    fn pkcs7_pad_unpad_and_tamper_detection() {
        let padded = pkcs7_pad(b"abc", 16);
        assert_eq!(padded.len(), 16);
        assert_eq!(padded[15], 13);
        assert_eq!(pkcs7_unpad(&padded, 16).unwrap(), b"abc");
        let mut bad = padded.clone();
        bad[15] = 3;
        assert!(pkcs7_unpad(&bad, 16).is_err());
        assert!(pkcs7_unpad(&bad[..15], 16).is_err());
    }

    #[test]
    fn key_adjust_truncates_and_pads() {
        assert_eq!(adjust_key("ab", 4, true).unwrap(), vec![b'a', b'b', 0, 0]);
        assert_eq!(adjust_key("abcdef", 4, true).unwrap(), b"abcd");
        assert_eq!(adjust_key("abcd", 4, false).unwrap(), b"abcd");
        assert!(adjust_key("abc", 4, false).is_err());
    }

    #[test]
    fn aes_ecb_roundtrip_matches_ciphertext() {
        // AES-128-ECB + PKCS7, key = 16 个 '0'
        let (cipher, _) =
            encrypt_symmetric(SymmetricAlgorithm::Aes128, "hello", "0123456789abcdef", true, false)
                .unwrap();
        assert_eq!(cipher, "Z0x+8454yr2c7JwSWCOmOQ==");
        let (plain, _) = decrypt_symmetric(
            SymmetricAlgorithm::Aes128,
            &cipher,
            "0123456789abcdef",
            true,
            false,
            true,
        )
        .unwrap();
        assert_eq!(plain, "hello");
    }

    #[test]
    fn des_roundtrip_in_hex() {
        let (cipher, _) =
            encrypt_symmetric(SymmetricAlgorithm::Des, "hello", "12345678", true, true).unwrap();
        let (plain, extra) =
            decrypt_symmetric(SymmetricAlgorithm::Des, &cipher, "12345678", true, true, true)
                .unwrap();
        assert_eq!(plain, "hello");
        assert!(extra.contains("hex"));
    }

    #[test]
    fn crypto_detect_format() {
        assert!(detect_cipher_format("deadbeef"));
        assert!(!detect_cipher_format("5Hyf7N2g=="));
        assert!(!detect_cipher_format(""));
    }

    #[test]
    fn rsa_keygen_encrypt_decrypt_roundtrip() {
        let (public_pem, private_pem) = generate_rsa_key_pair(2048).unwrap();
        assert!(public_pem.contains("-----BEGIN PUBLIC KEY-----"));
        assert!(private_pem.contains("-----BEGIN PRIVATE KEY-----"));
        validate_public_key_pem(&public_pem).unwrap();
        validate_private_key_pem(&private_pem).unwrap();
        let cipher = encrypt_with_rsa("你好 RSA", &public_pem, false).unwrap();
        let plain = decrypt_with_rsa(&cipher, &private_pem, false).unwrap();
        assert_eq!(plain, "你好 RSA");
        let cipher_hex = encrypt_with_rsa("hex", &public_pem, true).unwrap();
        assert_eq!(decrypt_with_rsa(&cipher_hex, &private_pem, true).unwrap(), "hex");
    }

    #[test]
    fn rsa_validation_rejects_bad_pem() {
        assert!(validate_public_key_pem("not a pem").unwrap_err().contains("无效的 PEM 格式"));
        assert!(validate_private_key_pem("-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----").is_err());
    }
}
