//! 图片 blob 分块读取与上行

use std::time::Instant;

use serde_json::Value;
use tui_model::{BlobRef, caps};
use tui_protocol::{
    BlobGetParams, BlobGetResult, BlobPutParams, BlobPutResult, ResponseError, decode_base64,
    encode_base64, error_code,
};

use crate::profile;

use super::fixtures::sha256_hex;
use super::state::Upload;
use super::{Control, Server, business_error, decode_params, reply, to_value, unknown_session};

const IMAGE_MIME: [&str; 4] = ["image/png", "image/jpeg", "image/webp", "image/gif"];

impl Server {
    pub(super) fn blob_get(&self, params: Value) -> Result<Control, ResponseError> {
        let params: BlobGetParams = decode_params(params)?;
        let allowed = {
            let state = self.state.lock().unwrap();
            state.capabilities.contains(caps::CHAT_IMAGES)
                || state.capabilities.contains(caps::PROMPT_ATTACHMENTS)
        };
        if !allowed {
            return Err(ResponseError::capability_unavailable(
                profile::missing_capability(caps::CHAT_IMAGES, Some(&params.session)),
            ));
        }
        if params.max_bytes == 0 {
            return Err(ResponseError::new(
                error_code::INVALID_PARAMS,
                "max_bytes must be positive",
            ));
        }
        let state = self.state.lock().unwrap();
        let Some(session) = state.sessions.get(&params.session) else {
            return Err(unknown_session(&params.session));
        };
        let Some(stored) = session.blobs.get(&params.blob) else {
            return Err(business_error(
                format!("unknown blob `{}`", params.blob),
                Some(params.session.clone()),
            ));
        };
        let bytes = &stored.bytes;
        let len = bytes.len() as u64;
        if params.offset > len {
            return Err(business_error(
                format!("blob offset {} exceeds size {len}", params.offset),
                Some(params.session.clone()),
            ));
        }
        let start = usize::try_from(params.offset).unwrap_or(bytes.len());
        let take = (len - params.offset).min(u64::from(params.max_bytes));
        let end = start.saturating_add(usize::try_from(take).unwrap_or(0));
        let result = BlobGetResult {
            bytes_b64: encode_base64(&bytes[start..end]),
            next_offset: (end < bytes.len()).then_some(end as u64),
        };
        Ok(reply(to_value(&result), Vec::new()))
    }

    pub(super) fn blob_put(&self, params: Value) -> Result<Control, ResponseError> {
        let params: BlobPutParams = decode_params(params)?;
        self.require_cap(caps::PROMPT_ATTACHMENTS, Some(&params.session))?;
        let mime = params
            .mime
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_owned();
        if !IMAGE_MIME.contains(&mime.as_str()) {
            return Err(ResponseError::new(
                error_code::INVALID_PARAMS,
                format!("unsupported attachment mime `{}`", params.mime),
            ));
        }
        if params.size > self.limits.max_blob_bytes {
            return Err(business_error(
                format!(
                    "blob `{}` exceeds the {}-byte limit",
                    params.blob, self.limits.max_blob_bytes
                ),
                Some(params.session.clone()),
            ));
        }
        let bytes = decode_base64(&params.bytes_b64)
            .map_err(|error| ResponseError::new(error_code::INVALID_PARAMS, error.to_string()))?;
        let sha256 = params.sha256.to_lowercase();
        let mut state = self.state.lock().unwrap();
        let Some(session) = state.sessions.get_mut(&params.session) else {
            return Err(unknown_session(&params.session));
        };
        session.prune_uploads(Instant::now());
        if let Some(stored) = session.blobs.get(&params.blob) {
            let same = stored.mime == mime
                && stored.bytes.len() as u64 == params.size
                && stored.sha256 == sha256;
            if same {
                // 同一份字节已经收齐：重传按幂等成功应答，末块应答丢失后的重试才能收敛
                let result = BlobPutResult { next_offset: None };
                return Ok(reply(to_value(&result), Vec::new()));
            }
            return Err(business_error(
                format!(
                    "blob `{}` is already complete with different bytes",
                    params.blob
                ),
                Some(params.session.clone()),
            ));
        }

        let declarations_changed = session.uploads.get(&params.blob).is_some_and(|upload| {
            upload.mime != mime || upload.size != params.size || upload.sha256 != sha256
        });
        if declarations_changed {
            session.uploads.remove(&params.blob);
            return Err(business_error(
                format!("blob `{}` declarations changed mid-upload", params.blob),
                Some(params.session.clone()),
            ));
        }

        match session.uploads.get_mut(&params.blob) {
            Some(upload) => {
                if params.offset == 0 {
                    // 重试从首块重开：同一 id 的声明已经核对过，旧半截丢掉
                    upload.bytes.clear();
                } else if params.offset != upload.bytes.len() as u64 {
                    return Err(business_error(
                        format!(
                            "blob offset {} does not follow {}",
                            params.offset,
                            upload.bytes.len()
                        ),
                        Some(params.session.clone()),
                    ));
                }
                upload.bytes.extend_from_slice(&bytes);
                upload.touched = Instant::now();
            }
            None => {
                if params.offset != 0 {
                    return Err(business_error(
                        format!("blob offset {} must start at 0", params.offset),
                        Some(params.session.clone()),
                    ));
                }
                let mut upload = Upload {
                    mime,
                    size: params.size,
                    sha256,
                    bytes: Vec::new(),
                    touched: Instant::now(),
                };
                upload.bytes.extend_from_slice(&bytes);
                session.uploads.insert(params.blob.clone(), upload);
            }
        }

        let received = session
            .uploads
            .get(&params.blob)
            .map_or(0, |upload| upload.bytes.len() as u64);
        if received > params.size {
            session.uploads.remove(&params.blob);
            return Err(business_error(
                format!("blob `{}` bytes exceed the declared size", params.blob),
                Some(params.session.clone()),
            ));
        }
        if received < params.size {
            let result = BlobPutResult {
                next_offset: Some(received),
            };
            return Ok(reply(to_value(&result), Vec::new()));
        }

        let Some(upload) = session.uploads.remove(&params.blob) else {
            return Err(business_error(
                format!("blob `{}` lost its upload", params.blob),
                Some(params.session.clone()),
            ));
        };
        let actual = sha256_hex(&upload.bytes);
        if actual != upload.sha256 {
            return Err(business_error(
                format!("blob `{}` failed sha256 verification", params.blob),
                Some(params.session.clone()),
            ));
        }
        let blob = BlobRef {
            id: params.blob.clone(),
            mime: upload.mime,
            size: upload.size,
            sha256: upload.sha256,
            name: params.name.clone(),
        };
        session.store_blob(&blob, upload.bytes);
        let result = BlobPutResult { next_offset: None };
        Ok(reply(to_value(&result), Vec::new()))
    }
}
