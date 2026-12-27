//! 锋云 EVS 系列 `.upk_*.passed` 升级包解密。
//!
//! 格式（已用 EVS8000 V5.2.2、EVS7800 V4.8.7 官方明文/密文对验证）：
//!
//! ```text
//! passed = md5(plain_upk)[16] || upk_with_24_encrypted_bytes
//! ```
//!
//! 加密部分只有 24 字节，使用 3-key TripleDES-ECB。
//! K1 为云端下发的十进制文件密钥，K2 为网关固定密钥
//! `GW_SAVED_SECRETKEY = 1154682394054451845`，K3 为全 0。
//! DES 每个字节的最低位是奇偶校验位，所以全 0 与 `01 00 ... 00` 等效。

use cipher::{generic_array::GenericArray, BlockDecrypt, KeyInit};
use des::TdesEde3;
use md5::{Digest, Md5};
use serde::Serialize;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// 网关程序中固定的 `GW_SAVED_SECRETKEY`（十进制）。
pub const GW_SAVED_SECRET_KEY: u64 = 1_154_682_394_054_451_845;

const HEADER_LEN: u64 = 16;
const UPK_MAGIC: &[u8; 2] = b"PK";
const BLOCK_LEN: usize = 24;
const DES_BLOCK_LEN: usize = 8;
const BUFFER_SIZE: usize = 1024 * 1024;

#[derive(Debug)]
pub enum UpkError {
    Io(io::Error),
    InvalidKey(String),
    InvalidContainer(&'static str),
    Md5Mismatch { expected: String, actual: String },
}

impl fmt::Display for UpkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "文件读写失败: {e}"),
            Self::InvalidKey(msg) => write!(f, "文件密钥无效: {msg}"),
            Self::InvalidContainer(msg) => write!(f, "升级包格式错误: {msg}"),
            Self::Md5Mismatch { expected, actual } => write!(
                f,
                "解密后 MD5 不一致（期望 {expected}，实际 {actual}），请检查文件密钥"
            ),
        }
    }
}

impl std::error::Error for UpkError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for UpkError {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}

/// 可以在 Tauri 命令中直接序列化返回的解密结果。
#[derive(Debug, Clone, Serialize)]
pub struct DecryptReport {
    pub output_path: String,
    pub file_size: u64,
    pub md5: String,
    pub block_offset: u64,
}

/// 解析云端下发的十进制文件密钥。
///
/// JavaScript 的 `number` 只有 53 位精度，Tauri 侧必须传字符串。
pub fn parse_key_decimal(value: &str) -> Result<u64, UpkError> {
    let text = value.trim();
    if text.is_empty() {
        return Err(UpkError::InvalidKey("密钥为空".into()));
    }
    text.parse::<u64>()
        .map_err(|_| UpkError::InvalidKey(format!("不是有效的无符号 64 位十进制整数: {text}")))
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn decrypt_24(
    block: &mut [u8; BLOCK_LEN],
    key1: u64,
    key2: u64,
    key3: [u8; 8],
) -> Result<(), UpkError> {
    let mut key = [0u8; 24];
    key[..8].copy_from_slice(&key1.to_le_bytes());
    key[8..16].copy_from_slice(&key2.to_le_bytes());
    key[16..].copy_from_slice(&key3);

    let cipher = TdesEde3::new_from_slice(&key)
        .map_err(|_| UpkError::InvalidContainer("3DES 密钥长度错误"))?;
    for chunk in block.chunks_exact_mut(DES_BLOCK_LEN) {
        cipher.decrypt_block(GenericArray::from_mut_slice(chunk));
    }
    Ok(())
}

/// 用替换后的 24 字节明文覆盖当前输出块中的对应区间。
fn patch_overlap(
    chunk: &mut [u8],
    chunk_offset: u64,
    block_offset: u64,
    block_plain: &[u8; BLOCK_LEN],
) {
    let chunk_end = chunk_offset + chunk.len() as u64;
    let start = chunk_offset.max(block_offset);
    let end = chunk_end.min(block_offset + BLOCK_LEN as u64);
    if start >= end {
        return;
    }

    let dst = (start - chunk_offset) as usize;
    let src = (start - block_offset) as usize;
    let len = (end - start) as usize;
    chunk[dst..dst + len].copy_from_slice(&block_plain[src..src + len]);
}

fn temp_output_path(output: &Path) -> Result<PathBuf, UpkError> {
    let name = output
        .file_name()
        .ok_or(UpkError::InvalidContainer("输出路径缺少文件名"))?;
    let parent = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut temp_name = name.to_os_string();
    temp_name.push(format!(".part-{}-{nonce}", std::process::id()));
    Ok(parent.join(temp_name))
}

/// 解密 `.upk_*.passed`，流式写出 `.upk`，成功前不会留下半成品。
///
/// * `input`：加密的 `.passed` 文件
/// * `output`：解密后的 `.upk` 文件（可与输入相同，用临时文件原子替换）
/// * `key1_decimal`：云端下发的十进制文件密钥
///
/// 返回解密后文件的大小、MD5 以及 24 字节密文块的偏移。
pub fn decrypt_upk_file<P, Q>(
    input: P,
    output: Q,
    key1_decimal: &str,
) -> Result<DecryptReport, UpkError>
where
    P: AsRef<Path>,
    Q: AsRef<Path>,
{
    let input = input.as_ref();
    let output = output.as_ref();

    if !input.is_file() {
        return Err(UpkError::InvalidContainer("输入文件不存在或不是普通文件"));
    }
    if output.is_dir() {
        return Err(UpkError::InvalidContainer("输出路径是一个目录"));
    }

    let key1 = parse_key_decimal(key1_decimal)?;
    let total_size = fs::metadata(input)?.len();
    if total_size < HEADER_LEN + BLOCK_LEN as u64 {
        return Err(UpkError::InvalidContainer("文件过短"));
    }

    let mut reader = BufReader::with_capacity(BUFFER_SIZE, File::open(input)?);
    let mut expected_md5 = [0u8; 16];
    reader.read_exact(&mut expected_md5)?;

    let mut inner_head = [0u8; 8];
    reader.read_exact(&mut inner_head)?;
    if &inner_head[..2] != UPK_MAGIC {
        return Err(UpkError::InvalidContainer(
            "去掉 16 字节 MD5 头后不是 ZIP/UPK 数据",
        ));
    }

    let seed = u32::from_le_bytes(inner_head[4..8].try_into().unwrap());
    let block_offset = 1000u64 + (seed % BLOCK_LEN as u32) as u64;
    let inner_size = total_size - HEADER_LEN;
    if block_offset + BLOCK_LEN as u64 > inner_size {
        return Err(UpkError::InvalidContainer("3DES 密文块超出文件长度"));
    }

    reader.seek(SeekFrom::Start(HEADER_LEN + block_offset))?;
    let mut block_plain = [0u8; BLOCK_LEN];
    reader.read_exact(&mut block_plain)?;
    decrypt_24(&mut block_plain, key1, GW_SAVED_SECRET_KEY, [0u8; 8])?;
    reader.seek(SeekFrom::Start(HEADER_LEN))?;

    if let Some(parent) = output.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    let temp = temp_output_path(output)?;

    let write_result = (|| -> Result<String, UpkError> {
        {
            let file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temp)?;
            let mut writer = BufWriter::with_capacity(BUFFER_SIZE, file);
            let mut hasher = Md5::new();
            let mut buffer = vec![0u8; BUFFER_SIZE];
            let mut offset_in_inner = 0u64;

            loop {
                let n = reader.read(&mut buffer)?;
                if n == 0 {
                    break;
                }
                let chunk = &mut buffer[..n];
                patch_overlap(chunk, offset_in_inner, block_offset, &block_plain);
                hasher.update(&*chunk);
                writer.write_all(chunk)?;
                offset_in_inner += n as u64;
            }

            writer.flush()?;
            writer.get_ref().sync_all()?;
            let actually_written = offset_in_inner;
            if actually_written != inner_size {
                return Err(UpkError::InvalidContainer("解密过程中文件长度发生变化"));
            }

            let digest: [u8; 16] = hasher.finalize().into();
            if digest != expected_md5 {
                return Err(UpkError::Md5Mismatch {
                    expected: hex(&expected_md5),
                    actual: hex(&digest),
                });
            }
        }

        Ok(hex(&expected_md5))
    })();

    // 输入文件此时已经读完；先释放句柄，Windows 下也支持原地覆盖 input == output。
    drop(reader);

    let result = match write_result {
        Ok(md5) => {
            let rename_result = (|| -> Result<DecryptReport, UpkError> {
                // Windows 的 rename 不会覆盖已存在文件。
                #[cfg(windows)]
                if output.exists() {
                    fs::remove_file(output)?;
                }
                fs::rename(&temp, output)?;

                Ok(DecryptReport {
                    output_path: output.display().to_string(),
                    file_size: inner_size,
                    md5,
                    block_offset,
                })
            })();
            rename_result
        }
        Err(e) => Err(e),
    };

    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use cipher::BlockEncrypt;

    fn decode_hex(value: &str) -> Vec<u8> {
        let bytes = value.as_bytes();
        (0..bytes.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&value[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn decrypts_verified_evs8000_block() {
        let mut block: [u8; 24] = decode_hex("688cd74260dcfb1858f169463876dcbefd6fd25d1c1974e3")
            .try_into()
            .unwrap();
        decrypt_24(
            &mut block,
            2_598_469_187_150_696_664,
            GW_SAVED_SECRET_KEY,
            [0; 8],
        )
        .unwrap();
        assert_eq!(
            block.to_vec(),
            decode_hex("d909850a45e772c9ac51250e8adae2fc13d5b341e9f367e2")
        );
    }

    #[test]
    fn decrypts_verified_evs7800_block() {
        let mut block: [u8; 24] = decode_hex("3b12ba37695e5f0358de9ad90b8bc90aa4eedf03d2b4682a")
            .try_into()
            .unwrap();
        decrypt_24(
            &mut block,
            5_839_578_165_341_540_983,
            GW_SAVED_SECRET_KEY,
            [0; 8],
        )
        .unwrap();
        assert_eq!(
            block.to_vec(),
            decode_hex("437ed4e9c97cf682f20699afdd1c685a60d4a41355c52dab")
        );
    }

    #[test]
    fn parses_decimal_key() {
        assert_eq!(
            parse_key_decimal("2598469187150696664").unwrap(),
            2_598_469_187_150_696_664
        );
        assert!(parse_key_decimal("").is_err());
        assert!(parse_key_decimal("18446744073709551616").is_err());
        assert!(parse_key_decimal("not-a-number").is_err());
    }

    #[test]
    fn decrypts_synthetic_container_end_to_end() {
        let mut inner = vec![0u8; 4096];
        for (i, b) in inner.iter_mut().enumerate() {
            *b = (i % 251) as u8;
        }
        inner[..4].copy_from_slice(b"PK\x03\x04");
        inner[4..8].copy_from_slice(&20u32.to_le_bytes()); // block offset = 1000 + 20 = 1020
        inner[1020..1044].copy_from_slice(&(0u8..24).collect::<Vec<_>>());

        // 外层 16 字节是“解密后明文”的 MD5，必须在加密这 24 字节之前算。
        let md5 = Md5::digest(&inner);
        let plain_inner = inner.clone();

        let mut key = [0u8; 24];
        key[..8].copy_from_slice(&2_598_469_187_150_696_664u64.to_le_bytes());
        key[8..16].copy_from_slice(&GW_SAVED_SECRET_KEY.to_le_bytes());
        let cipher = TdesEde3::new_from_slice(&key).unwrap();
        for block in inner[1020..1044].chunks_exact_mut(8) {
            cipher.encrypt_block(GenericArray::from_mut_slice(block));
        }

        let mut passed = Vec::with_capacity(16 + inner.len());
        passed.extend_from_slice(&md5);
        passed.extend_from_slice(&inner);

        let root = std::env::temp_dir().join(format!(
            "evs-upk-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let input = root.join("package.passed");
        let output = root.join("package.upk");
        fs::write(&input, &passed).unwrap();

        let report = decrypt_upk_file(&input, &output, "2598469187150696664").unwrap();
        assert_eq!(report.file_size, inner.len() as u64);
        assert_eq!(report.block_offset, 1020);
        assert_eq!(fs::read(&output).unwrap(), plain_inner);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[ignore = "set EVS_UPK_PASSED, EVS_UPK_PLAIN and EVS_UPK_KEY1 to run against an official sample"]
    fn decrypts_official_package_from_env() {
        let passed = std::env::var("EVS_UPK_PASSED").unwrap();
        let plain = std::env::var("EVS_UPK_PLAIN").unwrap();
        let key1 = std::env::var("EVS_UPK_KEY1").unwrap();
        let output = std::env::temp_dir().join(format!(
            "evs-upk-official-{}-{}.upk",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));

        let report = decrypt_upk_file(&passed, &output, &key1).unwrap();
        let expected = fs::read(&plain).unwrap();
        assert_eq!(fs::read(&output).unwrap(), expected);
        assert_eq!(report.file_size, expected.len() as u64);
        assert_eq!(report.md5, hex(&Md5::digest(&expected)));
        let _ = fs::remove_file(output);
    }
}
