//! iAP2 TLV 组格式：编码（发送端）与解析（回读校验）。
//!
//! 组帧规则（carplayd `crates/metadata/src/tlv.rs` 文档，经真机抓包确认，公有领域来源）：
//! `[len:BE16（含 4 字节组头）][param_id:BE16][value...]`；组可嵌套（组的 value 本身是组序列）。
//! 同一 param_id 重复出现 = 列表语义（Apple `card=2`，如 0x5204 的 LaneInformation）。
//!
//! 本模块为 AACourier 的发送端原语；解析侧供 roundtrip 测试与会话层读取 0x5200/0x5203 使用。

/// TLV 组序列编码器。
#[derive(Default)]
pub struct TlvBuf {
    buf: Vec<u8>,
}

impl TlvBuf {
    pub fn new() -> Self {
        Self { buf: Vec::new() }
    }

    /// 追加一个原始组。`len` 头含 4 字节组头本身。
    pub fn push_raw(&mut self, pid: u16, value: &[u8]) {
        let len = (4 + value.len()) as u16;
        self.buf.extend_from_slice(&len.to_be_bytes());
        self.buf.extend_from_slice(&pid.to_be_bytes());
        self.buf.extend_from_slice(value);
    }

    pub fn push_u8(&mut self, pid: u16, v: u8) {
        self.push_raw(pid, &[v]);
    }

    pub fn push_bool(&mut self, pid: u16, v: bool) {
        self.push_u8(pid, v as u8);
    }

    pub fn push_u16(&mut self, pid: u16, v: u16) {
        self.push_raw(pid, &v.to_be_bytes());
    }

    pub fn push_i16(&mut self, pid: u16, v: i16) {
        self.push_raw(pid, &v.to_be_bytes());
    }

    pub fn push_u32(&mut self, pid: u16, v: u32) {
        self.push_raw(pid, &v.to_be_bytes());
    }

    pub fn push_u64(&mut self, pid: u16, v: u64) {
        self.push_raw(pid, &v.to_be_bytes());
    }

    /// 追加 UTF-8 字符串参数：**值尾补 NUL**（iAP2 TLV 的 C 字符串约定）。
    ///
    /// 线格式对齐三源实证：catplay `CsmString` 编码补 NUL（真机互操作栈）、
    /// carplayd 解码器容忍去 NUL（BMW 真机观测）、Apple 规格为 null-terminated。
    /// 解析侧用 [`utf8_lossy`]（容忍带/不带 NUL）。
    pub fn push_utf8(&mut self, pid: u16, s: &str) {
        let mut v = s.as_bytes().to_vec();
        v.push(0);
        self.push_raw(pid, &v);
    }

    /// `uint16[]` 参数：单个组，值为连续 BE16。
    pub fn push_u16_array(&mut self, pid: u16, vs: &[u16]) {
        let mut val = Vec::with_capacity(vs.len() * 2);
        for v in vs {
            val.extend_from_slice(&v.to_be_bytes());
        }
        self.push_raw(pid, &val);
    }

    /// 嵌套组：`inner` 的完整字节作为本组的 value。
    pub fn push_group(&mut self, pid: u16, inner: &TlvBuf) {
        self.push_raw(pid, inner.as_bytes());
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.buf
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.buf
    }
}

/// 解析错误。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TlvError {
    /// 数据在组头或组体中间截断。
    Truncated,
    /// 声明长度小于组头（最小 4）。
    BadLen,
}

/// 走一遍平铺组序列，边界安全，不 panic。
/// 返回 `(param_id, value)` 列表；同 id 重复出现时按线上顺序全部保留（列表语义）。
pub fn parse_groups(data: &[u8]) -> Result<Vec<(u16, &[u8])>, TlvError> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < data.len() {
        if data.len() - i < 4 {
            return Err(TlvError::Truncated);
        }
        let len = u16::from_be_bytes([data[i], data[i + 1]]) as usize;
        let pid = u16::from_be_bytes([data[i + 2], data[i + 3]]);
        if len < 4 {
            return Err(TlvError::BadLen);
        }
        let end = i + len;
        if end > data.len() {
            return Err(TlvError::Truncated);
        }
        out.push((pid, &data[i + 4..end]));
        i = end;
    }
    Ok(out)
}

/// 容错的 UTF-8 字符串解码：容忍带尾 NUL（iAP2 C 字符串约定）与不带两种形态
/// （carplayd 真机观测解码器同款容忍度）。空值返回 None。
pub fn utf8_lossy(val: &[u8]) -> Option<String> {
    if val.is_empty() {
        return None;
    }
    let trimmed = if val.last() == Some(&0) { &val[..val.len() - 1] } else { val };
    Some(String::from_utf8_lossy(trimmed).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_scalar() {
        let mut t = TlvBuf::new();
        t.push_u8(1, 7);
        t.push_u16(2, 0x1234);
        t.push_u32(3, 0xdead_beef);
        t.push_u64(4, 42);
        t.push_utf8(5, "滨江大道");
        let bytes = t.as_bytes().to_vec();
        let groups = parse_groups(&bytes).unwrap();
        assert_eq!(groups.len(), 5);
        assert_eq!(groups[0], (1u16, &[7u8][..]));
        assert_eq!(groups[1], (2u16, &[0x12, 0x34][..]));
        assert_eq!(groups[2], (3u16, &[0xde, 0xad, 0xbe, 0xef][..]));
        assert_eq!(groups[3], (4u16, &42u64.to_be_bytes()[..]));
        // 字符串线形态：尾 NUL（iAP2 C 字符串约定）
        assert_eq!(groups[4], (5u16, "滨江大道\0".as_bytes()));
        assert_eq!(utf8_lossy(groups[4].1).as_deref(), Some("滨江大道"));
    }

    #[test]
    fn nested_group() {
        let mut inner = TlvBuf::new();
        inner.push_u8(1, 2);
        inner.push_u8(3, 4);
        let mut outer = TlvBuf::new();
        outer.push_group(2, &inner);
        let groups = parse_groups(outer.as_bytes()).unwrap();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].0, 2);
        let sub = parse_groups(groups[0].1).unwrap();
        assert_eq!(sub[0], (1u16, &[2u8][..]));
        assert_eq!(sub[1], (3u16, &[4u8][..]));
    }

    #[test]
    fn repeated_pid_is_list() {
        let mut t = TlvBuf::new();
        t.push_u8(2, 0x11);
        t.push_u8(2, 0x22);
        let groups = parse_groups(t.as_bytes()).unwrap();
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].0, 2);
        assert_eq!(groups[1].0, 2);
    }

    #[test]
    fn truncated_rejected() {
        assert_eq!(parse_groups(&[0x00, 0x05]), Err(TlvError::Truncated));
        assert_eq!(parse_groups(&[0x00, 0x01, 0x00, 0x00]), Err(TlvError::BadLen));
    }
}
