//! What the renderer still compiles, told to the scripts: a loading screen stays up until
//! `ui::compiling()` is zero, and the window opens once `ui::is_drawn()`.
use bevy::prelude::*;
use bevy::render::render_resource::{CachedPipelineState, PipelineCache, PipelineDescriptor};
use bevy::render::{Render, RenderApp, RenderSystems};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

#[derive(Default)]
struct Work {
    compiling: AtomicU32,
    ui_drawn: AtomicBool,
}

/// Shared by the main and the render world. Without a renderer nothing compiles and all is drawn.
#[derive(Resource, Clone, Default)]
pub struct ShaderWork(Arc<Work>);

impl ShaderWork {
    /// Pipelines that are queued or being created.
    pub fn compiling(&self) -> u32 {
        self.0.compiling.load(Ordering::Relaxed)
    }

    /// Was a frame rendered with the UI's pipeline ready?
    pub fn ui_drawn(&self) -> bool {
        self.0.ui_drawn.load(Ordering::Relaxed)
    }
}

pub(crate) fn plugin(app: &mut App) {
    let work = ShaderWork::default();
    match app.get_sub_app_mut(RenderApp) {
        Some(render) => {
            render
                .insert_resource(work.clone())
                .add_systems(Render, report.in_set(RenderSystems::Cleanup));
        }
        None => work.0.ui_drawn.store(true, Ordering::Relaxed),
    }
    app.insert_resource(work);
}

fn report(work: Res<ShaderWork>, cache: Res<PipelineCache>) {
    let waiting = cache.waiting_pipelines().count() as u32;
    work.0.compiling.store(waiting, Ordering::Relaxed);
    if !work.ui_drawn() {
        let drawn = cache.pipelines().any(|p| {
            matches!(p.state, CachedPipelineState::Ok(_))
                && matches!(&p.descriptor, PipelineDescriptor::RenderPipelineDescriptor(d) if d.label.as_deref() == Some("ui_pipeline"))
        });
        work.0.ui_drawn.store(drawn, Ordering::Relaxed);
    }
}
