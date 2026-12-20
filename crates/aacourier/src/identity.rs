//! 已知车机只读验证，避免错误的自动发现结果触发上游的“解绑后重新配对”。
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use catplay_hap::{HomekitIdentity, HomekitStorage, HomekitStorageError, HomekitStorageRef};
use ring::signature::Ed25519KeyPair;
use uuid::Uuid;

/// 已知对端的验证期间只暴露这一份公钥。catplay 先尝试明文 SETUP，明文成功时
/// 不会请求密钥；因此还须在整个握手成功后检查是否确实进入了配对验证路径。
pub(crate) struct PinnedCar {
    store: HomekitStorageRef,
    id: Uuid,
    consulted: AtomicBool,
}

impl PinnedCar {
    pub(crate) fn new(store: HomekitStorageRef, id: Uuid) -> Arc<Self> {
        Arc::new(Self {
            store,
            id,
            consulted: AtomicBool::new(false),
        })
    }

    pub(crate) fn key_consulted(&self) -> bool {
        self.consulted.load(Ordering::Acquire)
    }
}

impl HomekitIdentity for PinnedCar {
    fn device_ed25519_keypair(&self) -> Arc<Ed25519KeyPair> {
        self.store.device_ed25519_keypair()
    }

    fn device_id(&self) -> Uuid {
        self.store.device_id()
    }
}

impl HomekitStorage for PinnedCar {
    fn find_paired_by_id(&self, id: &Uuid) -> Option<[u8; 32]> {
        if id != &self.id {
            return None;
        }
        let key = self.store.find_paired_by_id(id)?;
        self.consulted.store(true, Ordering::Release);
        Some(key)
    }

    fn paired_ids(&self) -> Vec<Uuid> {
        vec![self.id]
    }

    fn unpair(&self, _: &Uuid) -> Result<bool, HomekitStorageError> {
        Err(HomekitStorageError::Failed)
    }

    fn add_paired(&self, _: Uuid, _: [u8; 32]) -> Result<(), HomekitStorageError> {
        Err(HomekitStorageError::Failed)
    }

    fn flush(&self) -> Result<(), HomekitStorageError> {
        Ok(())
    }
}

/// 同目录原子替换。持久档案不重复写相同内容；运行态事件只在 tmpfs 更新。
pub(crate) fn publish(path: &Path, data: &[u8], durable: bool) -> io::Result<()> {
    if durable && fs::read(path).is_ok_and(|old| old == data) {
        return Ok(());
    }
    let tmp = path.with_extension(format!("{}.tmp", Uuid::new_v4()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    let result = (|| {
        file.write_all(data)?;
        if durable {
            file.sync_all()?;
        }
        fs::rename(&tmp, path)?;
        if durable {
            File::open(
                path.parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or(Path::new(".")),
            )?
            .sync_all()?;
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

/// 只存在于本次进程、当前会话的就绪通知。Python 同时校验子进程存活与 PID。
#[derive(Default)]
pub(crate) struct Online(Option<std::path::PathBuf>);

impl Online {
    pub fn set(&mut self, name: &str, ready: bool) {
        if !ready {
            if let Some(path) = self.0.take() { let _ = fs::remove_file(path); }
        } else if self.0.is_none() {
            let Some(dir) = std::env::var_os("AAC_RUNTIME_DIR") else { return; };
            let path = Path::new(&dir).join(name);
            match publish(&path, std::process::id().to_string().as_bytes(), false) {
                Ok(()) => self.0 = Some(path),
                Err(e) => eprintln!("[aacourier] {name} 就绪通知失败：{e}"),
            }
        }
    }
}

impl Drop for Online {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() { let _ = fs::remove_file(path); }
    }
}

/// WPP 关联只用于显示偏好。一条新引导只绑定一次，过期或不存在时交给 SDR 标识。
pub(crate) fn phone_hint() -> Option<Uuid> {
    let path = Path::new(&std::env::var_os("AAC_RUNTIME_DIR")?).join("phone-hint");
    let meta = fs::metadata(&path).ok()?;
    let value = fs::read_to_string(&path).ok()?;
    fs::remove_file(path).ok()?;
    if meta.modified().ok()?.elapsed().ok()? > std::time::Duration::from_secs(50) {return None;}
    Uuid::parse_str(value.trim()).ok()
}
