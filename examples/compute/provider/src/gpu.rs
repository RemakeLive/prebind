use std::io::{self, ErrorKind};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc,
};
use std::time::{Duration, Instant};

use prebind::{Bytes, Result};
use wgpu::util::{BufferInitDescriptor, DeviceExt};
use wgpu::{
    Backends, BindGroupDescriptor, BindGroupEntry, BufferDescriptor, BufferUsages,
    CommandEncoderDescriptor, ComputePassDescriptor, ComputePipeline, ComputePipelineDescriptor,
    Device, DeviceType, ErrorFilter, Instance, InstanceDescriptor, MapMode, PollError, PollType,
    Queue, ShaderModuleDescriptor, ShaderSource,
};

const DEADLINE: Duration = Duration::from_secs(2);
const WORKGROUP: u32 = 64;
pub(super) const MAX_PIXELS: usize = 65_536;

pub(super) enum Operation {
    Grayscale,
    Invert,
}

pub(super) struct Gpu {
    pub(super) adapter: String,
    device: Device,
    queue: Queue,
    grayscale: ComputePipeline,
    invert: ComputePipeline,
    fault: Arc<AtomicBool>,
}

impl Gpu {
    pub(super) fn open() -> Result<Self> {
        let backends = Instance::enabled_backend_features() & (Backends::VULKAN | Backends::DX12);
        if backends.is_empty() {
            return Err(unavailable());
        }
        let instance = Instance::new(InstanceDescriptor {
            backends,
            ..InstanceDescriptor::new_without_display_handle()
        });
        let adapter = pollster::block_on(instance.request_adapter(&Default::default()))
            .map_err(|_| unavailable())?;
        let info = adapter.get_info();
        let name: String = info
            .name
            .chars()
            .filter(|c| !c.is_control())
            .take(128)
            .collect();
        let kind = match info.device_type {
            DeviceType::Cpu => "Cpu/software".into(),
            kind => format!("{kind:?}"),
        };
        let adapter_label = format!("{name} ({:?}, {kind})", info.backend);
        let (device, queue) = pollster::block_on(adapter.request_device(&Default::default()))
            .map_err(|_| failed("device setup"))?;
        let fault = Arc::new(AtomicBool::new(false));
        let uncaptured = fault.clone();
        device.on_uncaptured_error(Arc::new(move |_: wgpu::Error| {
            uncaptured.store(true, Ordering::Release);
        }));
        let lost = fault.clone();
        device.set_device_lost_callback(move |_, _| lost.store(true, Ordering::Release));
        let (grayscale, invert) = scoped(&device, "pipeline setup", || {
            let shader = device.create_shader_module(ShaderModuleDescriptor {
                label: Some("prebind fixed RGBA8 transforms"),
                source: ShaderSource::Wgsl(include_str!("rgba.wgsl").into()),
            });
            let pipeline = |entry| {
                device.create_compute_pipeline(&ComputePipelineDescriptor {
                    label: Some(entry),
                    layout: None,
                    module: &shader,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    cache: None,
                })
            };
            (pipeline("grayscale"), pipeline("invert"))
        })?;
        let gpu = Self {
            adapter: adapter_label,
            device,
            queue,
            grayscale,
            invert,
            fault,
        };
        gpu.ready()?;
        Ok(gpu)
    }

    pub(super) fn ready(&self) -> Result<()> {
        if self.fault.load(Ordering::Acquire) {
            return Err(failed("device session"));
        }
        Ok(())
    }

    pub(super) fn transform(
        &self,
        rgba: &[u8],
        pixels: u32,
        operation: Operation,
    ) -> Result<Bytes> {
        self.ready()?;
        let pipeline = match operation {
            Operation::Grayscale => &self.grayscale,
            Operation::Invert => &self.invert,
        };
        let deadline = Instant::now() + DEADLINE;
        let (readback, mapped, submission) = scoped(&self.device, "dispatch", || {
            let storage = self.device.create_buffer_init(&BufferInitDescriptor {
                label: None,
                contents: rgba,
                usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC,
            });
            let size = rgba.len() as u64;
            let readback = self.device.create_buffer(&BufferDescriptor {
                label: None,
                size,
                usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let binding = self.device.create_bind_group(&BindGroupDescriptor {
                label: None,
                layout: &pipeline.get_bind_group_layout(0),
                entries: &[BindGroupEntry {
                    binding: 0,
                    resource: storage.as_entire_binding(),
                }],
            });
            let mut encoder = self
                .device
                .create_command_encoder(&CommandEncoderDescriptor::default());
            {
                let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor::default());
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, &binding, &[]);
                pass.dispatch_workgroups(pixels.div_ceil(WORKGROUP), 1, 1);
            }
            encoder.copy_buffer_to_buffer(&storage, 0, &readback, 0, size);
            let (done, mapped) = mpsc::sync_channel(1);
            encoder.map_buffer_on_submit(&readback, MapMode::Read, .., move |result| {
                let _ = done.try_send(result);
            });
            let submission = self.queue.submit([encoder.finish()]);
            (readback, mapped, submission)
        })?;
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(timeout());
        }
        self.device
            .poll(PollType::Wait {
                submission_index: Some(submission),
                timeout: Some(remaining),
            })
            .map_err(|error| match error {
                PollError::Timeout => timeout(),
                _ => failed("submission"),
            })?;
        mapped
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(|error| match error {
                mpsc::RecvTimeoutError::Timeout => timeout(),
                mpsc::RecvTimeoutError::Disconnected => failed("readback"),
            })?
            .map_err(|_| failed("readback"))?;
        let result = readback
            .get_mapped_range(..)
            .map_err(|_| failed("readback"))?
            .to_vec();
        readback.unmap();
        self.ready()?;
        Ok(result.into())
    }
}

fn scoped<T>(device: &Device, operation: &'static str, f: impl FnOnce() -> T) -> Result<T> {
    let memory = device.push_error_scope(ErrorFilter::OutOfMemory);
    let internal = device.push_error_scope(ErrorFilter::Internal);
    let validation = device.push_error_scope(ErrorFilter::Validation);
    let result = f();
    let validation = pollster::block_on(validation.pop());
    let internal = pollster::block_on(internal.pop());
    let memory = pollster::block_on(memory.pop());
    if validation.is_some() || internal.is_some() || memory.is_some() {
        return Err(failed(operation));
    }
    Ok(result)
}

fn timeout() -> io::Error {
    io::Error::new(
        ErrorKind::TimedOut,
        "Compute GPU readback deadline exceeded",
    )
}

fn unavailable() -> io::Error {
    io::Error::new(
        ErrorKind::Unsupported,
        "no Vulkan or DX12 Compute adapter is available",
    )
}

fn failed(operation: &'static str) -> io::Error {
    io::Error::other(format!("Compute GPU {operation} failed"))
}
