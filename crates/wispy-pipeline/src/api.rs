//! Public image HTTP protocol, isolated from transport for offline tests.
use crate::{validate_layers, write_json, Plan};
use anyhow::{ensure, Context, Result};
use image::RgbaImage;
use serde_json::{json, Value};
use std::{io::Cursor, path::Path, time::Duration};
use wispy_scene::Size;

pub const DEFAULT_MODEL: &str = "gemini-nano-banana-3";
const MAX_API_BYTES: usize = 256 << 20;
const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
pub fn base64(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16
            | (c.get(1).copied().unwrap_or(0) as u32) << 8
            | c.get(2).copied().unwrap_or(0) as u32;
        out.push(ALPHABET[(n >> 18) as usize] as char);
        out.push(ALPHABET[((n >> 12) & 63) as usize] as char);
        out.push(if c.len() > 1 {
            ALPHABET[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if c.len() > 2 {
            ALPHABET[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}
pub fn unbase64(s: &str) -> Result<Vec<u8>> {
    ensure!(
        s.len() <= MAX_API_BYTES && s.len().is_multiple_of(4),
        "invalid/oversized base64 PNG"
    );
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    for (i, c) in s.as_bytes().chunks_exact(4).enumerate() {
        let mut v = [0u32; 4];
        let mut pad = 0;
        for j in 0..4 {
            if c[j] == b'=' {
                ensure!(j >= 2 && i == s.len() / 4 - 1, "invalid base64 padding");
                pad += 1;
            } else {
                ensure!(pad == 0, "invalid base64 padding");
                v[j] = ALPHABET
                    .iter()
                    .position(|x| *x == c[j])
                    .context("invalid base64 alphabet")? as u32;
            }
        }
        ensure!(
            pad <= 2 && (pad != 2 || v[1] & 15 == 0) && (pad != 1 || v[2] & 3 == 0),
            "invalid base64 trailing bits"
        );
        let n = v[0] << 18 | v[1] << 12 | v[2] << 6 | v[3];
        out.push((n >> 16) as u8);
        if pad < 2 {
            out.push((n >> 8) as u8);
        }
        if pad == 0 {
            out.push(n as u8);
        }
    }
    Ok(out)
}
fn png_bytes(img: &RgbaImage) -> Result<Vec<u8>> {
    let mut out = Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png)?;
    Ok(out.into_inner())
}
fn request(model: &str, img: &RgbaImage, prompt: String, background: &str) -> Result<Value> {
    ensure!(
        img.width() > 0 && img.height() > 0 && img.width() <= 8192 && img.height() <= 8192,
        "API input dimensions must be 1..8192"
    );
    ensure!(
        !model.is_empty()
            && model.len() <= 120
            && model
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')),
        "invalid image model id"
    );
    let bytes = png_bytes(img)?;
    ensure!(
        bytes.len() <= MAX_API_BYTES / 2,
        "source too large for API; use manual backend"
    );
    Ok(
        json!({"model":model,"store":false,"input":[{"type":"image","mime_type":"image/png","data":base64(&bytes)},{"type":"text","text":prompt}],"generation_config":{"thinking_level":"high"},"response_format":{"type":"image","mime_type":"image/png","background":background}}),
    )
}
pub fn layer_request(model: &str, plan: &Plan, source: &RgbaImage) -> Result<Value> {
    plan.validate()?;
    ensure!(plan.parts.len() <= 6, "API generation supports at most six parts per pass; refine a coarse plan in subsequent passes");
    let mut prompt=format!("Decompose this image into {} separate full-canvas RGBA PNG layers, exactly {}x{} pixels each, in ONE response in the following back-to-front order. Preserve exact original coordinates, scale, colours, identity and all watermarks/signatures. No crop or recentering. Reconstruct occluded pixels at motion seams. Return one PNG per id, never a sheet. Request: {}.\nBackground {}: {}. Keep this entire clean plate opaque.\n",plan.parts.len()+1,source.width(),source.height(),plan.request,plan.background.id,plan.background.prompt);
    for p in &plan.parts {
        prompt.push_str(&format!("Part {}: {}. Isolate on true transparent alpha at the original position; preserve soft edges.\n",p.id,p.prompt));
    }
    // auto is required for a mixed opaque-plate / transparent-parts decomposition.
    let mut body = request(model, source, prompt, "auto")?;
    output_size(
        &mut body,
        Size {
            width: source.width(),
            height: source.height(),
        },
    );
    Ok(body)
}
pub fn outpaint_request(
    model: &str,
    plate: &RgbaImage,
    canvas: Size,
    offset: [i32; 2],
) -> Result<Value> {
    ensure!(
        (1..=8192).contains(&canvas.width) && (1..=8192).contains(&canvas.height),
        "outpaint dimensions must be 1..8192"
    );
    let mut body = request(model,plate,format!("Extend the scene naturally, no new subjects, no text. Return ONE opaque RGBA PNG exactly {}x{} pixels. Preserve every original plate pixel unchanged in the region starting at ({},{}), original size {}x{}. Extend ONLY outside that region. Preserve all watermarks/signatures. Do not resize the source region.",canvas.width,canvas.height,offset[0],offset[1],plate.width(),plate.height()),"opaque")?;
    output_size(&mut body, canvas);
    Ok(body)
}
fn output_size(body: &mut Value, size: Size) {
    let (mut a, mut b) = (size.width, size.height);
    while b != 0 {
        let r = a % b;
        a = b;
        b = r;
    }
    body["response_format"]["aspect_ratio"] =
        json!(format!("{}:{}", size.width / a, size.height / a));
    body["response_format"]["image_size"] = json!(match size.width.max(size.height) {
        0..=1024 => "1K",
        1025..=2048 => "2K",
        2049..=4096 => "4K",
        _ => "8K",
    });
}
/// Extract only model output images; never mistake input echoes or thought blocks for layers.
pub fn images(response: &Value) -> Result<Vec<Vec<u8>>> {
    let steps = response
        .get("steps")
        .and_then(Value::as_array)
        .context("image API response has no steps")?;
    let mut out = vec![];
    let mut bytes = 0;
    for step in steps.iter().filter(|s| s["type"] == "model_output") {
        for block in step
            .get("content")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|b| b["type"] == "image")
        {
            ensure!(
                block["mime_type"] == "image/png",
                "image API must return PNG"
            );
            let img = unbase64(
                block["data"]
                    .as_str()
                    .context("image block has no base64 data")?,
            )?;
            bytes += img.len();
            ensure!(
                bytes <= MAX_API_BYTES && out.len() < 32,
                "image API response exceeds limits"
            );
            out.push(img);
        }
    }
    ensure!(
        !out.is_empty(),
        "image API returned no images (possibly filtered or refused)"
    );
    Ok(out)
}
pub fn decode_png(bytes: &[u8], rgba: bool) -> Result<RgbaImage> {
    ensure!(
        bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "API image is not PNG"
    );
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), image::ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(wispy_scene::MAX_BYTES);
    reader.limits(limits);
    let img = reader.decode()?;
    ensure!(
        !rgba
            || matches!(
                img.color(),
                image::ColorType::Rgba8 | image::ColorType::Rgba16
            ),
        "API part must have RGBA alpha"
    );
    Ok(img.into_rgba8())
}
pub struct HttpResponse {
    pub status: u32,
    pub body: Vec<u8>,
}
/// Four attempts total, 1/2/4 second backoff. Errors contain no request/key/body.
pub fn with_retry(
    mut send: impl FnMut() -> Result<HttpResponse>,
    mut wait: impl FnMut(Duration),
) -> Result<Value> {
    for attempt in 0..4 {
        match send() {
            Ok(r) if (200..300).contains(&r.status) => {
                ensure!(
                    r.body.len() <= MAX_API_BYTES,
                    "image API response exceeds 256 MiB"
                );
                return serde_json::from_slice(&r.body)
                    .map_err(|_| anyhow::anyhow!("image API returned invalid JSON"));
            }
            Ok(r) if !matches!(r.status, 408 | 429 | 500 | 502 | 503 | 504) => anyhow::bail!(
                "image API HTTP {}; check model availability, key and policy",
                r.status
            ),
            _ if attempt < 3 => wait(Duration::from_secs(1 << attempt)),
            _ => anyhow::bail!("image API unavailable after four attempts"),
        }
    }
    unreachable!()
}
pub fn call(body: &Value) -> Result<Value> {
    let key = std::env::var("WISPY_IMAGE_API_KEY")
        .context("set WISPY_IMAGE_API_KEY to your own image API key")?;
    ensure!(
        !key.is_empty() && key.bytes().all(|b| b.is_ascii_graphic()),
        "invalid WISPY_IMAGE_API_KEY"
    );
    let bytes = serde_json::to_vec(body)?;
    ensure!(
        bytes.len() <= MAX_API_BYTES,
        "image request exceeds 256 MiB"
    );
    with_retry(|| http(&bytes, &key), std::thread::sleep)
}
pub fn save_layers(plan: &Plan, source: &Path, response: &Value, out: &Path) -> Result<()> {
    ensure!(!out.exists(), "layer destination already exists");
    let bytes = images(response)?;
    let ids = plan.ids();
    ensure!(
        bytes.len() == ids.len(),
        "API returned {} images, expected {}; no files written",
        bytes.len(),
        ids.len()
    );
    let parent = out
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent)?;
    let stage = tempfile::tempdir_in(parent)?;
    for (i, (id, bytes)) in ids.iter().zip(bytes).enumerate() {
        decode_png(&bytes, i != 0)?.save(stage.path().join(format!("{id}.png")))?;
    }
    write_json(&stage.path().join("order.json"), &ids)?;
    validate_layers(plan, source, stage.path())?;
    write_json(
        &stage.path().join("report.json"),
        &json!({"backend":"api","layers":ids}),
    )?;
    std::fs::rename(stage.path(), out)?;
    Ok(())
}
#[cfg(not(windows))]
fn http(_: &[u8], _: &str) -> Result<HttpResponse> {
    anyhow::bail!("image HTTP transport requires Windows")
}

#[cfg(windows)]
fn http(body: &[u8], key: &str) -> Result<HttpResponse> {
    use windows::{
        core::{w, PCWSTR},
        Win32::Networking::WinHttp::*,
    };
    struct Handle(*mut std::ffi::c_void);
    impl Handle {
        fn new(p: *mut std::ffi::c_void) -> Result<Self> {
            ensure!(!p.is_null(), "image HTTP transport failed");
            Ok(Self(p))
        }
    }
    impl Drop for Handle {
        fn drop(&mut self) {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
    // HTTPS only, fixed public host, no redirects (the secret never follows another host).
    unsafe {
        let session = Handle::new(WinHttpOpen(
            w!("Wispy/0.1"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ))?;
        WinHttpSetTimeouts(session.0, 30_000, 30_000, 300_000, 300_000)?;
        let connection = Handle::new(WinHttpConnect(
            session.0,
            w!("generativelanguage.googleapis.com"),
            443,
            0,
        ))?;
        let request = Handle::new(WinHttpOpenRequest(
            connection.0,
            w!("POST"),
            w!("/v1beta/interactions"),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        ))?;
        WinHttpSetOption(
            Some(request.0),
            WINHTTP_OPTION_REDIRECT_POLICY,
            Some(&WINHTTP_OPTION_REDIRECT_POLICY_NEVER.to_ne_bytes()),
        )?;
        let headers=format!("Content-Type: application/json\r\nx-goog-api-key: {key}\r\nApi-Revision: 2026-05-20\r\n").encode_utf16().collect::<Vec<_>>();
        WinHttpSendRequest(
            request.0,
            Some(&headers),
            Some(body.as_ptr().cast()),
            body.len() as u32,
            body.len() as u32,
            0,
        )?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut())?;
        let mut status = 0u32;
        let mut size = 4;
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&mut status as *mut u32).cast()),
            &mut size,
            std::ptr::null_mut(),
        )?;
        let mut data = Vec::new();
        let mut buffer = [0u8; 65536];
        loop {
            let mut read = 0;
            WinHttpReadData(
                request.0,
                buffer.as_mut_ptr().cast(),
                buffer.len() as u32,
                &mut read,
            )?;
            if read == 0 {
                break;
            }
            ensure!(
                data.len() + read as usize <= MAX_API_BYTES,
                "image API response exceeds 256 MiB"
            );
            data.extend_from_slice(&buffer[..read as usize]);
        }
        Ok(HttpResponse { status, body: data })
    }
}
