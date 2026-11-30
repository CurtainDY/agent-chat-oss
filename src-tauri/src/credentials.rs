use crate::Result;
use serde::Deserialize;

#[derive(Deserialize)]
pub(crate) struct MiniMaxCredential {
    provider: String,
    token: String,
}

#[derive(Deserialize)]
pub(crate) struct CompatibleCredential {
    endpoint: String,
    token: String,
}

pub(crate) fn save_compatible(credential: CompatibleCredential) -> Result<()> {
    let endpoint = crate::compatible::endpoint(&credential.endpoint)?;
    let token = credential.token.trim();
    if token.is_empty() || token.chars().any(char::is_control) {
        return Err("请输入有效的 API Key".into());
    }
    platform::store(&format!("Compatible/{endpoint}"), token)
}

pub(crate) fn compatible_token(endpoint: &str) -> Result<Option<String>> {
    platform::read(&format!("Compatible/{endpoint}"))
}

pub(crate) fn is_minimax(provider: &str) -> bool {
    matches!(provider, "minimax" | "minimax-cn")
}

pub(crate) fn save_minimax(credential: MiniMaxCredential) -> Result<()> {
    let token = credential.token.trim();
    if !is_minimax(&credential.provider) || token.is_empty() || token.contains('\0') {
        return Err("请输入有效的 MiniMax 令牌".into());
    }
    platform::store(&credential.provider, token)
}

pub(crate) fn minimax_token(provider: &str) -> Result<Option<String>> {
    if !is_minimax(provider) {
        return Ok(None);
    }
    platform::read(provider)
}

#[cfg(windows)]
mod platform {
    use crate::Result;
    use std::{ffi::c_void, io, ptr, slice};
    use windows_sys::Win32::{
        Foundation::ERROR_NOT_FOUND,
        Security::Credentials::{
            CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_MAX_CREDENTIAL_BLOB_SIZE,
            CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC,
        },
    };

    fn target(provider: &str) -> Vec<u16> {
        let service = if super::is_minimax(provider) { format!("AgentChat/MiniMax/{provider}") } else { format!("AgentChat/{provider}") };
        service
            .encode_utf16()
            .chain([0])
            .collect()
    }

    pub(super) fn store(provider: &str, token: &str) -> Result<()> {
        if token.len() > CRED_MAX_CREDENTIAL_BLOB_SIZE as usize {
            return Err("MiniMax 令牌超过凭据管理器的大小限制".into());
        }
        let mut name = target(provider);
        let mut bytes = token.as_bytes().to_vec();
        let credential = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: name.as_mut_ptr(),
            CredentialBlobSize: bytes.len() as u32,
            CredentialBlob: bytes.as_mut_ptr(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            ..CREDENTIALW::default()
        };
        // The target and token byte buffers live through the synchronous call.
        if unsafe { CredWriteW(&credential, 0) } == 0 {
            return Err(format!(
                "无法保存 MiniMax 令牌：{}",
                io::Error::last_os_error()
            ));
        }
        Ok(())
    }

    pub(super) fn read(provider: &str) -> Result<Option<String>> {
        let mut pointer: *mut CREDENTIALW = ptr::null_mut();
        // CredReadW allocates the returned structure. Its buffer stays valid until CredFree.
        if unsafe {
            CredReadW(
                target(provider).as_ptr(),
                CRED_TYPE_GENERIC,
                0,
                &mut pointer,
            )
        } == 0
        {
            let error = io::Error::last_os_error();
            return if error.raw_os_error() == Some(ERROR_NOT_FOUND as i32) {
                Ok(None)
            } else {
                Err(format!("无法读取 MiniMax 令牌：{error}"))
            };
        }
        unsafe {
            let credential = &*pointer;
            let token = if credential.CredentialBlobSize == 0 {
                Ok(None)
            } else {
                let bytes = slice::from_raw_parts(
                    credential.CredentialBlob,
                    credential.CredentialBlobSize as usize,
                );
                std::str::from_utf8(bytes)
                    .map(|value| Some(value.to_owned()))
                    .map_err(|_| "MiniMax 令牌格式无效".to_owned())
            };
            CredFree(pointer.cast::<c_void>());
            token
        }
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use crate::Result;
    use security_framework::passwords::{get_generic_password, set_generic_password};

    pub(super) fn store(account: &str, token: &str) -> Result<()> {
        set_generic_password("AgentChat", account, token.as_bytes()).map_err(crate::error)
    }

    pub(super) fn read(account: &str) -> Result<Option<String>> {
        match get_generic_password("AgentChat", account) {
            Ok(secret) => String::from_utf8(secret).map(Some).map_err(crate::error),
            Err(error) if error.code() == -25300 => Ok(None),
            Err(error) => Err(crate::error(error)),
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod platform {
    use crate::Result;

    pub(super) fn store(_: &str, _: &str) -> Result<()> {
        Err("此系统请通过环境变量或 Harness 配置提供 API Key".into())
    }

    pub(super) fn read(_: &str) -> Result<Option<String>> {
        Ok(None)
    }
}
