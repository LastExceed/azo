use std::cell::UnsafeCell;
use std::ffi::c_void;
use std::fmt;
use std::fmt::Debug;
use std::marker::PhantomPinned;
use std::pin::Pin;
use std::ptr::{NonNull, null_mut, slice_from_raw_parts_mut};
use std::slice;
use std::sync::Arc;
use azo_sys::TimeInfoFlags;
use closure_ffi::BareFnMutSync;
use tap::Pipe;

use crate::driver::Driver;
use crate::dto::{BufferSize, ChannelCounts, ChannelId, ChannelInfoResponse, Latencies, SamplePosition};
use crate::future::AsioFuture;
use crate::sys::{AsioMessage, Bool, BufferSwitch, BufferSwitchTimeInfo, Callbacks, ClockSource, ClockSourceIndex, DriverVersion, MessageSelector, SampleRate, SampleRateDidChange, Time};

pub type DecoratedResult<T> = Result<T, ErrorWithMessage>;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ErrorWithMessage {
	inner: crate::Error,
	message: String
}

impl fmt::Display for ErrorWithMessage {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "{} - {}", self.inner, self.message)
	}
}

#[expect(clippy::absolute_paths, reason = "name collision")]
impl std::error::Error for ErrorWithMessage {
	fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
		Some(&self.inner)
	}
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FriendlyHandle<Inner: Driver>(Arc<Inner>);

impl<Inner: Driver + 'static> FriendlyHandle<Inner> {
	pub fn new(driver: Inner) -> Self {
		driver
		.pipe(Arc::new)
		.pipe(Self)
	}
	
	/// See [`Driver::init`].
	pub fn init(&self) -> Result<(), String> {
		self
		.0
		.init(null_mut())
		.ok_or_else(|| self.last_error())
	}
	
	/// See [`Driver::name`].
	#[must_use]
	pub fn name(&self) -> String {
		self
		.0
		.name()
		.to_string_lossy()
		.into_owned()
	}
	
	/// See [`Driver::version`].
	#[must_use]
	pub fn version(&self) -> DriverVersion {
		self.0.version()
	}
	
	/// See [`Driver::start`].
	pub fn start(&self) -> DecoratedResult<()> {
		self.decorate(self.0.start())
	}
	
	/// See [`Driver::stop`].
	pub fn stop(&self) -> DecoratedResult<()> {
		self.decorate(self.0.stop())
	}
	
	/// See [`Driver::channel_counts`].
	pub fn channel_counts(&self) -> DecoratedResult<ChannelCounts> {
		self.decorate(self.0.channel_counts())
	}
	
	/// See [`Driver::latencies`].
	pub fn latencies(&self) -> DecoratedResult<Latencies> {
		self.decorate(self.0.latencies())
	}
	
	/// See [`Driver::buffer_size`].
	pub fn buffer_size(&self) -> DecoratedResult<BufferSize> {
		self.decorate(self.0.buffer_size())
	}
	
	/// See [`Driver::can_sample_rate`].
	pub fn can_sample_rate(&self, sample_rate: SampleRate) -> DecoratedResult<()> {
		self.decorate(self.0.can_sample_rate(sample_rate))
	}
	
	/// See [`Driver::get_sample_rate`].
	pub fn get_sample_rate(&self) -> DecoratedResult<SampleRate> {
		self.decorate(self.0.get_sample_rate())
	}
		
	/// See [`Driver::set_sample_rate`].
	pub fn set_sample_rate(&self, sample_rate: SampleRate) -> DecoratedResult<()> {
		self.decorate(self.0.set_sample_rate(sample_rate))
	}
	
	/// See [`Driver::clock_sources`].
	pub fn clock_sources(&self) -> DecoratedResult<Vec<ClockSource>> {
		self.decorate(self.0.clock_sources())
	}
	
	/// See [`Driver::set_clock_source`].
	pub fn set_clock_source(&self, clock_source: ClockSourceIndex) -> DecoratedResult<()> {
		self.decorate(self.0.set_clock_source(clock_source))
	}
	
	/// See [`Driver::sample_position`].
	pub fn sample_position(&self) -> DecoratedResult<SamplePosition> {
		self.decorate(self.0.sample_position())
	}

	/// See [`Driver::channel_info`].
	pub fn channel_info(&self, channel_id: ChannelId) -> DecoratedResult<ChannelInfoResponse> {
		self.decorate(self.0.channel_info(channel_id))
	}
	
	/// See [`Driver::open_control_panel`].
	pub fn open_control_panel(&self) -> DecoratedResult<()> {
		self.decorate(self.0.open_control_panel())
	}
	
	/// See [`Driver::future`].
	pub fn future<T: AsioFuture>(&self, param: &mut T::Param) -> DecoratedResult<()> {
		self.decorate(self.0.future::<T>(param))
	}

	unsafe fn create_buffers(
		&self,
		channels: impl IntoIterator<Item=ChannelId>,
		buffer_size: i32,
		callbacks: *const Callbacks
	) -> DecoratedResult<impl Iterator<Item=[*mut c_void; 2]>> {
		self.decorate(unsafe { self.0.create_buffers(channels, buffer_size, callbacks) })
	}

	pub fn dispose_buffers(&self) -> DecoratedResult<()> {
		self.decorate(self.0.dispose_buffers())
	}
	
	pub fn output_ready(&self) -> DecoratedResult<()> {
		self.decorate(self.0.output_ready())
	}
	
	fn last_error(&self) -> String {
		self
		.0
		.last_error()
		.to_string_lossy()
		.into_owned()
	}
	
	fn decorate<T>(&self, res: crate::Result<T>) -> DecoratedResult<T> {
		res.map_err(|inner| ErrorWithMessage {
			inner,
			message: self.last_error(),
		})
	}
	
	pub fn prepare(
		&self,
		channels        : impl IntoIterator<Item=ChannelId> + Clone,
		buffer_size     : i32,
		cb_buffer_switch: impl for<'time, 'outer, 'inner> FnMut(&'time Time, &'outer mut [&'inner mut [u8]], bool) + Send + 'static,
        cb_asio_message : impl FnMut(MessageSelector, i32, *const c_void, *const f64) -> i32 + Send + 'static,
        cb_rate_change  : impl FnMut(SampleRate) + Send + 'static,
	) -> DecoratedResult<Pin<Box<CallbacksContainer<Inner>>>> {
		let sizes =
			channels
			.clone()
			.into_iter()
			.map(|id| self.channel_info(id))
			.collect::<DecoratedResult<Vec<_>>>()?
			.into_iter()
			.map(|info| info.sample_type.size().unwrap());

		let (container, sender) = CallbacksContainer::new(Arc::clone(&self.0), cb_buffer_switch, cb_asio_message, cb_rate_change);
		
		#[expect(clippy::unwrap_in_result, reason = "unrelated")]
		unsafe {
			self
			.create_buffers(channels, buffer_size, container.fn_pointers())?
			.pipe(|ptrs| RawSlices::new(ptrs.zip(sizes), buffer_size as _))
			.pipe(|raw_slices| sender.send(raw_slices))
			.expect("receiver should not get dropped prematurely");
		}
		
		Ok(container)
	}
}

type Bare<T> = BareFnMutSync<'static, T>;

#[derive(Debug)]
pub struct CallbacksContainer<Drv: Driver> {
	pointers: Callbacks,
    closures: FfiClosures,
	driver  : Arc<Drv>,
    _marker : PhantomPinned,
}

impl<Drv: Driver + 'static> CallbacksContainer<Drv> {
    fn new(
		driver          : Arc<Drv>,
        cb_buffer_switch: impl FnMut(&Time, &mut [&mut [u8]], bool) + Send + 'static,
        cb_asio_message : impl FnMut(MessageSelector, i32, *const c_void, *const f64) -> i32 + Send + 'static,
        cb_rate_change  : impl FnMut(SampleRate) + Send + 'static,
    ) -> (Pin<Box<Self>>, oneshot::Sender<RawSlices>) {
        let (sender, receiver) = oneshot::channel();
        
        // We can only assign the fn pointers *after* the struct is pinned, but unlike regular raw pointers,
        // fn pointers are implicitly non-nullable, so letting them dangle even momentarily is UB.
        // We avoid this by filling in static no-op functions as placeholders.
        let mut pinned = Self {
			pointers: Callbacks::NOOP,
            closures: FfiClosures::new(Arc::clone(&driver), cb_buffer_switch, cb_asio_message, cb_rate_change, receiver),
			driver,
            _marker: PhantomPinned
        }
        .pipe(Box::pin);
    
        // SAFETY:
        // We just created the struct, so there is nothing relying on it being pinned yet.
        let mutable = unsafe { pinned.as_mut().get_unchecked_mut() };
        mutable.pointers = mutable.closures.to_pointers();
        
        (pinned, sender)
    }
    
	#[must_use]
    pub const fn fn_pointers(&self) -> &Callbacks {
        &self.pointers
    }

}

impl<Drv: Driver> Drop for CallbacksContainer<Drv> {
	fn drop(&mut self) {
		_ = self.driver.stop();
		_ = self.driver.dispose_buffers();
	}
}

struct FfiClosures {
    buffer_switch          : Bare<BufferSwitch>,
    sample_rate_did_change : Bare<SampleRateDidChange>,
    asio_message           : Bare<AsioMessage>,
    buffer_switch_time_info: Bare<BufferSwitchTimeInfo>,
}

impl FfiClosures {
    #[expect(clippy::clone_on_ref_ptr, reason = "sufficiently obvious from name")]
    fn new<Drv: Driver + 'static>(
		driver              : Arc<Drv>,
        mut on_buffer_switch: impl FnMut(&Time, &mut [&mut [u8]], bool) + Send + 'static,
        on_asio_message     : impl FnMut(MessageSelector, i32, *const c_void, *const f64) -> i32 + Send + 'static,
        on_rate_change      : impl FnMut(SampleRate) + Send + 'static,
        receiver            : oneshot::Receiver<RawSlices>
    ) -> Self {
        let mut raw_slices = None;
		let mut supports_output_ready = true;

        let shared_cb = move |time_ptr: *mut Time, dbuf_side: i32, direct_process: Bool| {			
			let mut time = unsafe {
				time_ptr
				.as_ref()
				.copied()
				.unwrap_or_default()
			};
			
			let d_proc = direct_process.try_into().unwrap_or(true); // assume C-style truthiness
			
			let minimal_flags = TimeInfoFlags::SYSTEM_TIME_VALID | TimeInfoFlags::SAMPLE_POSITION_VALID;
			if !time.time_info.flags.contains(minimal_flags) && d_proc && let Ok(pos) = driver.sample_position() {
				time.time_info.system_time     = pos.time_stamp.into();
				time.time_info.sample_position = pos.position.into();
				time.time_info.flags |= minimal_flags;
			}

            let slices =
                raw_slices
                .get_or_insert_with(|| receiver.try_recv().expect("BUG! Buffer switch callback called before buffer creation")) // if you're hitting this, please open an issue
                .0
                [dbuf_side as usize]
                .pipe_as_mut(|raw| unsafe { slice::from_raw_parts_mut(raw.as_mut_ptr().cast(), raw.len()) });

            on_buffer_switch(&time, slices, d_proc);
			
			if d_proc && supports_output_ready {
				let result = driver.output_ready();
				if result.is_err() {
					supports_output_ready = false;
				}
			}

            time_ptr
        };

    let shared_cb_arc1 =
        shared_cb
        .pipe(UnsafeCell::new) // because only 1 of the 2 callbacks will actually be called
        .pipe(SharedCb)
        .pipe(Arc::new);
    let shared_cb_arc2 = shared_cb_arc1.clone();
        
        Self {
            buffer_switch          : Bare::new_system(move |buffer_side, direct_process| unsafe { shared_cb_arc1.0.get().as_mut().unwrap()(null_mut(), buffer_side, direct_process); }),
            sample_rate_did_change : Bare::new_system(on_rate_change),
            asio_message           : Bare::new_system(on_asio_message),
            buffer_switch_time_info: Bare::new_system(move |time_ptr, buffer_side, direct_process| unsafe { shared_cb_arc2.0.get().as_mut().unwrap()(time_ptr, buffer_side, direct_process) })
        }
    }

    fn to_pointers(&self) -> Callbacks {
        Callbacks {
            buffer_switch          : self.buffer_switch          .bare(),
            buffer_switch_time_info: self.buffer_switch_time_info.bare(),
            sample_rate_did_change : self.sample_rate_did_change .bare(),
            asio_message           : self.asio_message           .bare(),
        }
    }
}

impl Debug for FfiClosures {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct(stringify!(Closures))
            .field("buffer_switch"          , &self.buffer_switch          .bare())
            .field("sample_rate_did_change" , &self.sample_rate_did_change .bare())
            .field("asio_message"           , &self.asio_message           .bare())
            .field("buffer_switch_time_info", &self.buffer_switch_time_info.bare())
            .finish()
    }
}

struct SharedCb<Callback: FnMut(*mut Time, i32, Bool) -> *mut Time>(UnsafeCell<Callback>);
unsafe impl<Callback: FnMut(*mut Time, i32, Bool) -> *mut Time> Send for SharedCb<Callback> {}
unsafe impl<Callback: FnMut(*mut Time, i32, Bool) -> *mut Time> Sync for SharedCb<Callback> {}

struct RawSlices([Box<[NonNull<[u8]>]>; 2]);
unsafe impl Send for RawSlices {}

impl RawSlices {
    #[expect(clippy::tuple_array_conversions, reason = "from/into would be more noisy in this case")]
    #[expect(clippy::min_ident_chars, reason = "only for pattern matching")]
    pub unsafe fn new(
        buffer_ptrs: impl Iterator<Item = ([*mut c_void; 2], usize)>,
        buffer_size: usize
    ) -> Self {
        buffer_ptrs
        .map(|(dbuf, sample_size)|
            dbuf
            .map(|ptr|
                slice_from_raw_parts_mut(ptr.cast(), buffer_size * sample_size)
                .pipe(NonNull::new)
                .unwrap()
            )
        )
        .map(|[a,b]| (a,b))
        .unzip()
        .pipe(|(a,b)| [a,b])
        .map(Vec::into_boxed_slice)
        .pipe(Self)
    }
}