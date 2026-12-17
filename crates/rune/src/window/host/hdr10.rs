//! Opt-in PQ presentation on the existing Wayland swapchain.
use super::Host;
use rune_gpu::{SurfaceConfiguration, TextureFormat, TextureUsages};

#[derive(Default)]
pub(in crate::window) struct State {
    pub(super) active: Option<Output>,
    unavailable: bool,
}

pub(super) struct Output {
    sdr: SurfaceConfiguration,
    blend: bool,
    size: (u32, u32),
    pub(super) view: rune_gpu::TextureView,
    pub(super) encoder: Box<dyn crate::app::headless_stepper::HdrEncoder>,
}

fn linear_view(device: &rune_gpu::Device, (width, height): (u32, u32)) -> rune_gpu::TextureView {
    device
        .create_texture(&rune_gpu::TextureDescriptor {
            label: Some("HDR linear composition"),
            size: rune_gpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: rune_gpu::TextureDimension::D2,
            format: TextureFormat::Rgba16Float,
            usage: TextureUsages::RENDER_ATTACHMENT
                | TextureUsages::TEXTURE_BINDING
                | TextureUsages::COPY_SRC,
            view_formats: &[],
        })
        .create_view(&Default::default())
}

pub(super) fn sync(host: &mut Host) {
    if !host.wayland {
        return;
    }
    let (Some(w), Some((gpu, renderer))) = (host.win.as_mut(), host.gpu.as_mut()) else {
        return;
    };
    let Some(surface) = w.surface.as_ref() else {
        return;
    };
    let size = (w.config.width, w.config.height);
    if w.hdr10.unavailable || w.alpha.is_some() || size.0 == 0 || size.1 == 0 {
        return;
    }
    let rt = host.app.rt_mut();
    // Use the painted draw list. A queued or preloaded video must not change the window.
    let want = rt.surfaces.iter().any(|d| {
        d.opacity > 0.
            && d.surface
                .latest()
                .is_some_and(|f| match f.color.transfer {
                    crate::image::Transfer::Pq => true,
                    crate::image::Transfer::Srgb | crate::image::Transfer::Bt709 => {
                        d.surface.inverse_tone_mapping()
                    }
                    _ => false,
                })
    });
    if want == w.hdr10.active.is_some() {
        if let Some(o) = &mut w.hdr10.active {
            if o.size != size {
                o.view = linear_view(&gpu.device, size);
                o.size = size;
            }
        }
        return;
    }
    // Keep the original SDR configuration across resizes. Change the renderer only
    // after the new swapchain is configured, before acquiring its first drawable.
    let (mut config, output, blend, target) = if let Some(o) = &w.hdr10.active {
        (
            o.sdr.clone(),
            None,
            o.blend,
            crate::window::blend_target(o.sdr.format, o.blend),
        )
    } else {
        let fmt = TextureFormat::Rgb10a2Unorm;
        if !surface
            .get_capabilities(&gpu.adapter)
            .color_spaces(fmt)
            .contains(rune_gpu::SurfaceColorSpaces::BT2100_PQ)
        {
            w.hdr10.unavailable = true;
            return;
        }
        let Some(encoder) = crate::app::tooling_hooks::make_hdr_encoder(
            &gpu.device,
            &gpu.queue,
            fmt,
            crate::tooling::CaptureEncode::pq(crate::image::PQ_PEAK_NITS),
        ) else {
            return;
        };
        let mut cfg = w.config.clone();
        cfg.format = fmt;
        cfg.color_space = rune_gpu::SurfaceColorSpace::Bt2100Pq;
        cfg.view_formats.clear();
        cfg.usage = TextureUsages::RENDER_ATTACHMENT;
        let output = Output {
            sdr: w.config.clone(),
            blend: rt.srgb_blend(),
            size,
            view: linear_view(&gpu.device, size),
            encoder,
        };
        (cfg, Some(output), false, TextureFormat::Rgba16Float)
    };
    (config.width, config.height) = size;
    if crate::window::surface::configure_checked(surface, gpu, &config).is_err() {
        w.hdr10.unavailable = want;
        // A failed demotion or failed rollback needs the usual surface recovery.
        w.surface_ok =
            want && crate::window::surface::configure_checked(surface, gpu, &w.config).is_ok();
        return;
    }
    w.config = config;
    w.hdr10.active = output;
    w.bump_swap_generation();
    w.damage.reset();
    w.presented = None;
    rt.set_srgb_blend(blend);
    renderer.core.set_surface_headroom(if want {
        crate::image::PQ_PEAK_NITS / crate::image::SDR_REFERENCE_WHITE_NITS
    } else {
        1.0
    });
    crate::window::rebuild_renderer_core(&gpu.device, renderer, target, rt);
}
