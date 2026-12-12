use crate::{draw::Draw, Gpu};
use anyhow::{ensure, Result};
use wispy_scene::Package;
/// Reuses the device, uploaded scene, fixed-step solver and readback allocation.
/// Seeking backwards resets physics to rest and replays its fixed steps.
pub struct Offscreen {
    gpu: Gpu,
    draw: Draw,
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    readback: wgpu::Buffer,
    size: [u32; 2],
    stride: u32,
}
impl Offscreen {
    pub fn new(package: &Package, size: [u32; 2]) -> Result<Self> {
        let gpu = Gpu::new(false)?;
        let draw = Draw::new(&gpu, package, size, wgpu::TextureFormat::Rgba8Unorm)?;
        let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("offscreen frame"),
            size: wgpu::Extent3d {
                width: size[0],
                height: size[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        let stride = (size[0] * 4).div_ceil(256) * 256;
        let readback = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("offscreen readback"),
            size: stride as u64 * size[1] as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        Ok(Self {
            gpu,
            draw,
            texture,
            view,
            readback,
            size,
            stride,
        })
    }
    pub fn frame(&mut self, time: f32) -> Result<image::RgbaImage> {
        ensure!(
            time.is_finite() && (0. ..=3600.).contains(&time),
            "preview time must be 0..3600 seconds"
        );
        self.gpu
            .queue
            .submit(Some(self.draw.encode(&self.gpu, &self.view, time, [0.; 2])));
        self.draw.submitted(&self.gpu);
        let mut encoder = self.gpu.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            self.texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &self.readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(self.stride),
                    rows_per_image: Some(self.size[1]),
                },
            },
            self.texture.size(),
        );
        self.gpu.queue.submit(Some(encoder.finish()));
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        self.readback
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |r| {
                let _ = tx.send(r);
            });
        self.gpu.device.poll(wgpu::PollType::wait_indefinitely())?;
        rx.recv()??;
        let mapped = self.readback.slice(..).get_mapped_range();
        let mut out = image::RgbaImage::new(self.size[0], self.size[1]);
        for (dst, src) in out
            .chunks_exact_mut(self.size[0] as usize * 4)
            .zip(mapped.chunks_exact(self.stride as usize))
        {
            dst.copy_from_slice(&src[..self.size[0] as usize * 4]);
        }
        drop(mapped);
        self.readback.unmap();
        Ok(out)
    }
}
pub fn render_to_rgba(package: &Package, size: [u32; 2], time: f32) -> Result<Vec<u8>> {
    Ok(Offscreen::new(package, size)?.frame(time)?.into_raw())
}
pub fn contact_sheet(frames: &[image::RgbaImage]) -> Result<image::RgbaImage> {
    ensure!(
        !frames.is_empty() && frames.len() <= 64,
        "contact sheet needs 1..64 frames"
    );
    let (w, h) = frames[0].dimensions();
    ensure!(
        frames.iter().all(|f| f.dimensions() == (w, h)),
        "frame sizes differ"
    );
    let cols = (frames.len() as f64).sqrt().ceil() as u32;
    let rows = (frames.len() as u32).div_ceil(cols);
    ensure!(
        w as u64 * cols as u64 * h as u64 * rows as u64 * 4 <= 256 << 20,
        "contact sheet exceeds 256 MiB"
    );
    let mut out = image::RgbaImage::new(w * cols, h * rows);
    for (i, f) in frames.iter().enumerate() {
        image::imageops::replace(
            &mut out,
            f,
            (i as u32 % cols * w) as i64,
            (i as u32 / cols * h) as i64,
        );
    }
    Ok(out)
}
pub fn encode_gif<W: std::io::Write>(
    out: W,
    frames: impl IntoIterator<Item = Result<image::RgbaImage>>,
    fps: u32,
) -> Result<()> {
    ensure!((1..=100).contains(&fps), "GIF fps must be 1..100");
    let mut encoder = image::codecs::gif::GifEncoder::new_with_speed(out, 10);
    encoder.set_repeat(image::codecs::gif::Repeat::Infinite)?;
    for (i, frame) in frames.into_iter().enumerate() {
        // GIF delays are centiseconds. Distribute rounding error across frames.
        let delay = (((i + 1) as u64 * 100 / fps as u64) - (i as u64 * 100 / fps as u64)) * 10;
        encoder.encode_frame(image::Frame::from_parts(
            frame?,
            0,
            0,
            image::Delay::from_numer_denom_ms(delay as u32, 1),
        ))?;
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use image::AnimationDecoder;
    #[test]
    fn gif_and_sheet_dimensions_and_timing() -> Result<()> {
        let frames = vec![image::RgbaImage::from_pixel(32, 18, image::Rgba([40, 80, 120, 255])); 5];
        let sheet = contact_sheet(&frames)?;
        assert_eq!(sheet.dimensions(), (96, 36));
        let mut png = std::io::Cursor::new(Vec::new());
        sheet.write_to(&mut png, image::ImageFormat::Png)?;
        assert_eq!(image::load_from_memory(png.get_ref())?.width(), 96);
        let mut gif = Vec::new();
        encode_gif(&mut gif, frames.into_iter().map(Ok), 20)?;
        let decoder = image::codecs::gif::GifDecoder::new(std::io::Cursor::new(gif))?;
        let frames = decoder.into_frames().collect_frames()?;
        assert_eq!(frames.len(), 5);
        assert_eq!(frames[0].buffer().dimensions(), (32, 18));
        assert_eq!(frames[0].delay().numer_denom_ms(), (50, 1));
        let mut gif = Vec::new();
        encode_gif(
            &mut gif,
            (0..24).map(|_| Ok(image::RgbaImage::new(8, 8))),
            24,
        )?;
        let frames = image::codecs::gif::GifDecoder::new(std::io::Cursor::new(gif))?
            .into_frames()
            .collect_frames()?;
        assert_eq!(
            frames
                .iter()
                .map(|f| f.delay().numer_denom_ms().0)
                .sum::<u32>(),
            1000
        );
        assert!(contact_sheet(&[]).is_err());
        Ok(())
    }
}
