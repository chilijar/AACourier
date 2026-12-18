//! BlueZ 引导助手。调用方把同一个已授权的 RFCOMM 流接到 stdin/stdout，
//! 将热点口令文件作为最后一个参数传入（只传路径，口令不进命令行）。

use std::io::{self, Read, Write};

use aahost::wireless::{bootstrap, WifiBootstrap};

struct Duplex;

impl Read for Duplex {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        io::stdin().read(buf)
    }
}

impl Write for Duplex {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        io::stdout().write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        io::stdout().flush()
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [endpoint, ssid, bssid, key_file] = args.as_slice() else {
        return Err("用法：aac-wpp <IPv4:port> <SSID> <BSSID> <key-file>".into());
    };
    let bssid = bssid
        .split(':')
        .map(|octet| u8::from_str_radix(octet, 16))
        .collect::<Result<Vec<_>, _>>()?
        .try_into()
        .map_err(|_| "BSSID 应有六个字节")?;
    let key = std::fs::read_to_string(key_file)?;
    let config = WifiBootstrap {
        endpoint: endpoint.parse()?,
        ssid,
        key: key.trim_end_matches(['\r', '\n']),
        bssid,
    };
    bootstrap(&mut Duplex, &config)?;
    eprintln!("[wpp] 手机已报告 Wi-Fi 连接成功");
    Ok(())
}
