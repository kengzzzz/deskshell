//! The keepalive's GPU loop: a ring of tiny fenced jobs on its own Vulkan device.

use std::mem::ManuallyDrop;
use std::slice;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::{self, Thread};
use std::time::{Duration, Instant};

use ash::vk;
use tracing::{info, warn};

pub const INTERVAL: Duration = Duration::from_millis(5);
/// A fill finishes in well under 1 ms unless the driver holds it.
pub const LATE: Duration = Duration::from_millis(20);
/// Few, since open fences cost the game frames even when idle: 2048 took 8% in CS2.
const SLOTS: usize = 16;
/// How long a pause or a stop waits for the jobs in flight.
const DRAIN_WAIT: Duration = Duration::from_millis(50);
pub const WARN_EVERY: Duration = Duration::from_secs(1);
const FILL_BYTES: vk::DeviceSize = 4;
const NVIDIA: u32 = 0x10de;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("cannot load libvulkan: {0}")]
    Load(#[from] ash::LoadingError),
    #[error("no NVIDIA GPU")]
    NoGpu,
    #[error("the NVIDIA GPU has no graphics queue")]
    NoQueue,
    #[error("no device-local memory for the job")]
    NoMemory,
    #[error("no command buffers")]
    NoCommands,
    #[error("{0} failed: {1}")]
    Vulkan(&'static str, vk::Result),
}

fn failed(step: &'static str) -> impl Fn(vk::Result) -> Error {
    move |result| Error::Vulkan(step, result)
}

/// Stop and pause, set from another thread. Each change wakes the loop's thread.
#[derive(Debug)]
pub struct Control {
    stop: AtomicBool,
    paused: AtomicBool,
    /// Loop iterations that were paused or could submit, for the watchdog.
    beats: AtomicU64,
    gpu: Thread,
}

impl Control {
    /// For a loop on the calling thread.
    pub fn new(paused: bool) -> Self {
        Self {
            stop: AtomicBool::new(false),
            paused: AtomicBool::new(paused),
            beats: AtomicU64::new(0),
            gpu: thread::current(),
        }
    }

    pub fn beat(&self) {
        self.beats
            .fetch_add(1, Ordering::Relaxed);
    }

    pub fn beats(&self) -> u64 {
        self.beats.load(Ordering::Relaxed)
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Release);
        self.gpu.unpark();
    }

    pub fn pause(&self, paused: bool) {
        self.paused
            .store(paused, Ordering::Release);
        self.gpu.unpark();
    }

    pub fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    pub fn paused(&self) -> bool {
        self.paused.load(Ordering::Acquire)
    }

    fn wait_while_paused(&self) {
        while self.paused() && !self.stopped() {
            thread::park();
        }
    }

    fn sleep_until(&self, deadline: Instant) {
        while !self.stopped() && !self.paused() {
            let now = Instant::now();
            if now >= deadline {
                return;
            }
            thread::park_timeout(deadline - now);
        }
    }
}

/// The next submit on the fixed schedule, restarted from `now` once it falls behind.
pub fn next_tick(previous: Instant, now: Instant) -> Instant {
    (previous + INTERVAL).max(now)
}

/// A run of consecutive late jobs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Hold {
    pub jobs: u64,
    /// Jobs still held when a pause or a stop ended the run.
    pub in_flight: u64,
    pub longest: Duration,
}

#[derive(Debug, Default)]
pub struct Tally {
    pub jobs: u64,
    pub late: u64,
    pub holds: u64,
    pub longest: Duration,
    pub paused: Duration,
    /// The longest time between two retire passes while not paused, so the loop's own delays show.
    pub away: Duration,
    open: Option<Hold>,
    /// The start of the last retire pass. Every job it left in flight was still pending then.
    pass: Option<Instant>,
}

impl Tally {
    /// Starts the count of `away` over, for a loop that begins or resumes.
    pub fn resume(&mut self, now: Instant) {
        self.pass = Some(now);
    }

    /// Notes a retire pass that began at `now`, once it is through.
    pub fn passed(&mut self, now: Instant) {
        if let Some(pass) = self.pass.replace(now) {
            self.away = self
                .away
                .max(now.saturating_duration_since(pass));
        }
    }

    /// How long a job was surely held: until the last pass, if that saw it pending. A fence says
    /// nothing about when it signalled, and a loop that was away sees it late.
    pub fn held(&self, submitted: Instant) -> Duration {
        self.pass
            .map_or(Duration::ZERO, |pass| {
                pass.saturating_duration_since(submitted)
            })
    }

    /// Counts a finished job and returns the hold an on-time job ends.
    pub fn finish(&mut self, held: Duration) -> Option<Hold> {
        self.longest = self.longest.max(held);
        if held <= LATE {
            return self.close();
        }
        self.late += 1;
        let hold = self.open.get_or_insert_default();
        hold.jobs += 1;
        hold.longest = hold.longest.max(held);
        None
    }

    pub fn close(&mut self) -> Option<Hold> {
        let hold = self.open.take()?;
        self.holds += 1;
        Some(hold)
    }

    /// Ends the run at a pause or a stop. Jobs in flight past `LATE` join the open hold, since a
    /// stall is what makes the user switch away or quit.
    pub fn cut(&mut self, in_flight: u64, oldest: Option<Duration>) -> Option<Hold> {
        if let Some(oldest) = oldest.filter(|&oldest| oldest > LATE) {
            self.longest = self.longest.max(oldest);
            let hold = self.open.get_or_insert_default();
            hold.in_flight = in_flight;
            hold.longest = hold.longest.max(oldest);
        }
        self.close()
    }
}

/// Holds summed for one warn.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Holds {
    pub holds: u64,
    pub jobs: u64,
    pub in_flight: u64,
    pub longest: Duration,
}

/// At most one hold warn a second, with the holds since the last one summed.
#[derive(Debug, Default)]
pub struct Warns {
    last: Option<Instant>,
    waiting: Option<Holds>,
}

impl Warns {
    pub fn add(&mut self, hold: Hold) {
        let waiting = self.waiting.get_or_insert_default();
        waiting.holds += 1;
        waiting.jobs += hold.jobs;
        waiting.in_flight += hold.in_flight;
        waiting.longest = waiting.longest.max(hold.longest);
    }

    pub fn due(&mut self, now: Instant) -> Option<Holds> {
        self.waiting?;
        if self
            .last
            .is_some_and(|last| now.saturating_duration_since(last) < WARN_EVERY)
        {
            return None;
        }
        self.last = Some(now);
        self.waiting.take()
    }

    pub fn flush(&mut self) -> Option<Holds> {
        self.waiting.take()
    }
}

fn log_holds(holds: Holds) {
    warn!(
        holds = holds.holds,
        jobs = holds.jobs,
        in_flight = holds.in_flight,
        longest = %millis(holds.longest),
        "the driver held the GPU keepalive's jobs"
    );
}

pub fn millis(duration: Duration) -> impl std::fmt::Display {
    std::fmt::from_fn(move |f| write!(f, "{:.1} ms", duration.as_secs_f64() * 1000.0))
}

/// Which slots hold jobs in flight. One queue runs the jobs in order, so they retire in
/// submission order.
#[derive(Debug)]
pub struct Ring {
    size: usize,
    oldest: usize,
    in_flight: usize,
    uncounted: usize,
}

impl Ring {
    pub fn new(size: usize) -> Self {
        Self { size, oldest: 0, in_flight: 0, uncounted: 0 }
    }

    pub fn free(&self) -> Option<usize> {
        (self.in_flight < self.size).then(|| (self.oldest + self.in_flight) % self.size)
    }

    pub fn submitted(&mut self) {
        self.in_flight += 1;
    }

    pub fn oldest(&self) -> Option<usize> {
        (self.in_flight > 0).then_some(self.oldest)
    }

    pub fn newest(&self) -> Option<usize> {
        (self.in_flight > 0).then(|| (self.oldest + self.in_flight - 1) % self.size)
    }

    /// Frees the oldest slot. Returns whether its job counts in the tally.
    pub fn retire(&mut self) -> bool {
        if self.in_flight == 0 {
            return false;
        }
        self.oldest = (self.oldest + 1) % self.size;
        self.in_flight -= 1;
        if self.uncounted == 0 {
            return true;
        }
        self.uncounted -= 1;
        false
    }

    /// The jobs in flight now never count, as after a pause.
    pub fn forget(&mut self) {
        self.uncounted = self.in_flight;
    }

    pub fn in_flight(&self) -> usize {
        self.in_flight
    }

    /// Jobs in flight that count in the tally.
    pub fn counted(&self) -> usize {
        self.in_flight - self.uncounted
    }

    pub fn oldest_counted(&self) -> Option<usize> {
        (self.in_flight > self.uncounted).then(|| (self.oldest + self.uncounted) % self.size)
    }
}

struct Slot {
    commands: vk::CommandBuffer,
    fence: vk::Fence,
    submitted: Instant,
}

/// Has no teardown: process exit frees the device at once, also with jobs held.
pub struct Gpu {
    // Never unloaded, since the device lives until the process exits.
    _entry: ManuallyDrop<ash::Entry>,
    device: ash::Device,
    queue: vk::Queue,
    slots: Box<[Slot]>,
    /// Goes out without a fence while every slot is in flight, so the game still gets its jobs.
    spare: vk::CommandBuffer,
    ring: Ring,
    warns: Warns,
    name: String,
}

impl Gpu {
    pub fn new() -> Result<Self, Error> {
        // SAFETY: loading libvulkan runs its initializers, which have no preconditions.
        let entry = ManuallyDrop::new(unsafe { ash::Entry::load() }?);
        let app = vk::ApplicationInfo::default()
            .application_name(c"deskshell-keepalive")
            .api_version(vk::API_VERSION_1_1);
        // SAFETY: valid create info.
        let instance = unsafe {
            entry.create_instance(
                &vk::InstanceCreateInfo::default().application_info(&app),
                None,
            )
        }
        .map_err(failed("vkCreateInstance"))?;
        // SAFETY: every call below gets this instance, a physical device of it, or the new device
        // and handles created on it, each with a valid create info.
        unsafe {
            let (gpu, properties) = instance
                .enumerate_physical_devices()
                .map_err(failed("vkEnumeratePhysicalDevices"))?
                .into_iter()
                .map(|gpu| (gpu, instance.get_physical_device_properties(gpu)))
                .find(|(_, properties)| properties.vendor_id == NVIDIA)
                .ok_or(Error::NoGpu)?;
            let name = properties
                .device_name_as_c_str()
                .map_or_else(
                    |_| String::from("NVIDIA GPU"),
                    |name| name.to_string_lossy().into_owned(),
                );
            let family = instance
                .get_physical_device_queue_family_properties(gpu)
                .iter()
                .position(|family| {
                    family
                        .queue_flags
                        .contains(vk::QueueFlags::GRAPHICS)
                })
                .and_then(|family| u32::try_from(family).ok())
                .ok_or(Error::NoQueue)?;
            let queues = [vk::DeviceQueueCreateInfo::default()
                .queue_family_index(family)
                .queue_priorities(&[1.0])];
            let device = instance
                .create_device(
                    gpu,
                    &vk::DeviceCreateInfo::default().queue_create_infos(&queues),
                    None,
                )
                .map_err(failed("vkCreateDevice"))?;
            let queue = device.get_device_queue(family, 0);

            let buffer = device
                .create_buffer(
                    &vk::BufferCreateInfo::default()
                        .size(FILL_BYTES * (SLOTS + 1) as vk::DeviceSize)
                        .usage(vk::BufferUsageFlags::TRANSFER_DST)
                        .sharing_mode(vk::SharingMode::EXCLUSIVE),
                    None,
                )
                .map_err(failed("vkCreateBuffer"))?;
            let needs = device.get_buffer_memory_requirements(buffer);
            let memory_type = instance
                .get_physical_device_memory_properties(gpu)
                .memory_types_as_slice()
                .iter()
                .zip(0_u32..)
                .find(|(kind, index)| {
                    needs.memory_type_bits & (1 << index) != 0
                        && kind
                            .property_flags
                            .contains(vk::MemoryPropertyFlags::DEVICE_LOCAL)
                })
                .map(|(_, index)| index)
                .ok_or(Error::NoMemory)?;
            let memory = device
                .allocate_memory(
                    &vk::MemoryAllocateInfo::default()
                        .allocation_size(needs.size)
                        .memory_type_index(memory_type),
                    None,
                )
                .map_err(failed("vkAllocateMemory"))?;
            device
                .bind_buffer_memory(buffer, memory, 0)
                .map_err(failed("vkBindBufferMemory"))?;

            let pool = device
                .create_command_pool(
                    &vk::CommandPoolCreateInfo::default().queue_family_index(family),
                    None,
                )
                .map_err(failed("vkCreateCommandPool"))?;
            let count = u32::try_from(SLOTS + 1).unwrap_or(u32::MAX);
            let mut commands = device
                .allocate_command_buffers(
                    &vk::CommandBufferAllocateInfo::default()
                        .command_pool(pool)
                        .level(vk::CommandBufferLevel::PRIMARY)
                        .command_buffer_count(count),
                )
                .map_err(failed("vkAllocateCommandBuffers"))?;
            let spare = commands
                .pop()
                .ok_or(Error::NoCommands)?;
            device
                .begin_command_buffer(
                    spare,
                    &vk::CommandBufferBeginInfo::default()
                        .flags(vk::CommandBufferUsageFlags::SIMULTANEOUS_USE),
                )
                .map_err(failed("vkBeginCommandBuffer"))?;
            // Spares in flight together write the same bytes, so each waits for the one before.
            device.cmd_pipeline_barrier(
                spare,
                vk::PipelineStageFlags::TRANSFER,
                vk::PipelineStageFlags::TRANSFER,
                vk::DependencyFlags::empty(),
                &[vk::MemoryBarrier::default()
                    .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                    .dst_access_mask(vk::AccessFlags::TRANSFER_WRITE)],
                &[],
                &[],
            );
            device.cmd_fill_buffer(
                spare,
                buffer,
                SLOTS as vk::DeviceSize * FILL_BYTES,
                FILL_BYTES,
                0,
            );
            device
                .end_command_buffer(spare)
                .map_err(failed("vkEndCommandBuffer"))?;
            let now = Instant::now();
            let slots = commands
                .into_iter()
                .zip((0..).map(|slot: vk::DeviceSize| slot * FILL_BYTES))
                .map(|(commands, offset)| {
                    let fence = device
                        .create_fence(&vk::FenceCreateInfo::default(), None)
                        .map_err(failed("vkCreateFence"))?;
                    device
                        .begin_command_buffer(commands, &vk::CommandBufferBeginInfo::default())
                        .map_err(failed("vkBeginCommandBuffer"))?;
                    // Each slot fills its own bytes, so jobs in flight never write the same memory.
                    device.cmd_fill_buffer(commands, buffer, offset, FILL_BYTES, 0);
                    device
                        .end_command_buffer(commands)
                        .map_err(failed("vkEndCommandBuffer"))?;
                    Ok(Slot { commands, fence, submitted: now })
                })
                .collect::<Result<Box<[Slot]>, Error>>()?;
            Ok(Self {
                _entry: entry,
                device,
                queue,
                slots,
                spare,
                ring: Ring::new(SLOTS),
                warns: Warns::default(),
                name,
            })
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn in_flight(&self) -> usize {
        self.ring.in_flight()
    }

    /// Submits every `INTERVAL` until `control` stops it, then counts the jobs still held.
    pub fn run(&mut self, control: &Control, tally: &mut Tally) -> Result<(), Error> {
        let result = self
            .stream(control, tally)
            .and_then(|()| self.drain(tally));
        self.cut(tally);
        if let Some(holds) = self.warns.flush() {
            log_holds(holds);
        }
        result
    }

    /// Never waits longer than 50 ms. A full ring beats no more, so the watchdog replaces a helper
    /// whose own jobs stay held.
    fn stream(&mut self, control: &Control, tally: &mut Tally) -> Result<(), Error> {
        let mut next = Instant::now();
        tally.resume(next);
        while !control.stopped() {
            // Before the next submit, which can release a held job.
            self.retire(tally)?;
            if control.paused() || self.ring.free().is_some() {
                control.beat();
            }
            if control.paused() {
                self.settle(tally)?;
                info!("the GPU keepalive pauses while the game is out of focus");
                let since = Instant::now();
                control.wait_while_paused();
                tally.paused += since.elapsed();
                self.ring.forget();
                if !control.stopped() {
                    info!("the GPU keepalive resumes, the game has the focus");
                }
                next = Instant::now();
                tally.resume(next);
                continue;
            }
            if let Some(index) = self.ring.free() {
                self.submit(index)?;
                tally.jobs += 1;
                // Blocks on the new job so the driver arms its completion event, the path the bug
                // holds. A held job never stops the stream, since the wait ends after one interval.
                self.wait(index, INTERVAL)?;
            } else {
                self.submit_spare()?;
                tally.jobs += 1;
            }
            let now = Instant::now();
            if let Some(holds) = self.warns.due(now) {
                log_holds(holds);
            }
            next = next_tick(next, now);
            control.sleep_until(next);
        }
        Ok(())
    }

    /// Ends the run before a pause, so no pause time gets into the tally.
    fn settle(&mut self, tally: &mut Tally) -> Result<(), Error> {
        self.drain(tally)?;
        self.cut(tally);
        if let Some(holds) = self.warns.due(Instant::now()) {
            log_holds(holds);
        }
        Ok(())
    }

    /// Retires what finishes within `DRAIN_WAIT`.
    fn drain(&mut self, tally: &mut Tally) -> Result<(), Error> {
        self.retire(tally)?;
        if let Some(newest) = self.ring.newest() {
            self.wait(newest, DRAIN_WAIT)?;
        }
        self.retire(tally)
    }

    fn cut(&mut self, tally: &mut Tally) {
        let oldest = self
            .ring
            .oldest_counted()
            .map(|slot| tally.held(self.slots[slot].submitted));
        let in_flight = u64::try_from(self.ring.counted()).unwrap_or(u64::MAX);
        if let Some(hold) = tally.cut(in_flight, oldest) {
            self.warns.add(hold);
        }
    }

    fn submit(&mut self, index: usize) -> Result<(), Error> {
        let slot = &mut self.slots[index];
        let submit = vk::SubmitInfo::default().command_buffers(slice::from_ref(&slot.commands));
        // SAFETY: the slot's last job finished, so its fence and commands are free, and only this
        // thread uses the queue.
        unsafe {
            self.device
                .reset_fences(slice::from_ref(&slot.fence))
                .map_err(failed("vkResetFences"))?;
            self.device
                .queue_submit(self.queue, slice::from_ref(&submit), slot.fence)
                .map_err(failed("vkQueueSubmit"))?;
        }
        // After the submit, so a delay before or inside it never counts as a hold.
        slot.submitted = Instant::now();
        self.ring.submitted();
        Ok(())
    }

    fn submit_spare(&self) -> Result<(), Error> {
        let submit = vk::SubmitInfo::default().command_buffers(slice::from_ref(&self.spare));
        // SAFETY: the spare may be in flight more than once, and only this thread uses the queue.
        unsafe {
            self.device.queue_submit(
                self.queue,
                slice::from_ref(&submit),
                vk::Fence::null(),
            )
        }
        .map_err(failed("vkQueueSubmit"))
    }

    fn wait(&self, index: usize, timeout: Duration) -> Result<(), Error> {
        let nanos = u64::try_from(timeout.as_nanos()).unwrap_or(u64::MAX);
        // SAFETY: the fence belongs to this device.
        match unsafe {
            self.device.wait_for_fences(
                slice::from_ref(&self.slots[index].fence),
                true,
                nanos,
            )
        } {
            Ok(()) | Err(vk::Result::TIMEOUT) => Ok(()),
            Err(result) => Err(Error::Vulkan("vkWaitForFences", result)),
        }
    }

    fn retire(&mut self, tally: &mut Tally) -> Result<(), Error> {
        // Before the checks, so a job left in flight was pending at this time.
        let now = Instant::now();
        while let Some(oldest) = self.ring.oldest() {
            let slot = &self.slots[oldest];
            // SAFETY: the fence belongs to this device.
            let done = unsafe { self.device.get_fence_status(slot.fence) }
                .map_err(failed("vkGetFenceStatus"))?;
            if !done {
                break;
            }
            let held = tally.held(slot.submitted);
            if self.ring.retire()
                && let Some(hold) = tally.finish(held)
            {
                self.warns.add(hold);
            }
        }
        tally.passed(now);
        Ok(())
    }
}
