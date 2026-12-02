use std::ffi::{CString, c_long, c_void};
use std::mem::MaybeUninit;
use std::num::NonZeroI32;
use std::{mem, ptr};
use crate::WinResult;
use crate::dto::*;
use crate::future::AsioFuture;
use crate::sys::*;
use crate::utils::{COMInit, ResultCodeExt, cast_decoupled, cstring_from_bytes_until_nul};
use crate::win::{CLSCTX_SERVER, CoCreateInstance, HWND};
use tap::Pipe;
use windows_core::{GUID, HSTRING, IUnknown};

#[cfg(feature = "host")]
pub use crate::host::Proxy;

pub trait Driver {
	/// The spec unfortunately does not elaborate on the purpose of the parameter.
	#[must_use]
	fn init(&self, window_handle: Option<HWND>) -> bool;

	/// Usually (but not necessarily) the same as [`Metadata::description`].
	#[must_use]
	fn name(&self) -> CString;
	
	/// Intended to be the major ASIO version (`2` since the release of ASIO 2.0 in 1999),
	/// but technically allowed to be higher by spec, and many report their own (independent) version this way.
	#[must_use]
	fn version(&self) -> DriverVersion;
	
	/// Retrieves a message associated with the recentmost error.
	#[must_use]
	fn last_error(&self) -> CString;
	
	/// Drivers typically invoke [`Callbacks::buffer_switch`] / [`Callbacks::buffer_switch_time_info`]
	/// 1+ times during (or immediately after) this function call to prime the output buffer(s).
	fn start(&self) -> crate::Result<()>;
	
	/// Halts the streaming.<br>
	/// The driver remains ready to resume via [`Self::start`].
	fn stop(&self) -> crate::Result<()>;
	
	/// Returns the number of channels in each direction.
	fn channel_counts(&self) -> crate::Result<ChannelCounts>;
	
	/// Accounts for buffer size, assuming [`BufferSize::preferred`]
	/// when called before [`Self::create_buffers`].
	fn latencies(&self) -> crate::Result<Latencies>;
	
	/// Retrieves buffer size(s) supported by the driver.<br>
	/// These can depend on the current sample rate.
	fn buffer_size(&self) -> crate::Result<BufferSize>;
	
	/// Checks whether the specified `sample_rate` is supported.
	fn can_sample_rate(&self, sample_rate: SampleRate) -> crate::Result<()>;
	
	/// Returns the current sample rate.
	fn get_sample_rate(&self) -> crate::Result<SampleRate>;
		
	/// 0 = external sync
	fn set_sample_rate(&self, sample_rate: SampleRate) -> crate::Result<()>;
	
	/// Retrieves a list of all clock sources available to this driver.
	fn clock_sources(&self) -> crate::Result<Vec<ClockSource>>;
	
	/// Selects a [`ClockSource`], as enumerated via [`Self::clock_sources`]
	fn set_clock_source(&self, clock_source: ClockSourceIndex) -> crate::Result<()>;
	
	/// Tells the driver to open its GUI
	fn sample_position(&self) -> crate::Result<SamplePosition>;

	fn channel_info(&self, channel_id: ChannelId) -> crate::Result<ChannelInfoResponse>;

	fn dispose_buffers(&self) -> crate::Result<()>;
	
	/// Tells the driver to open its GUI
	fn open_control_panel(&self) -> crate::Result<()>;
	
	/// Tells the driver that the host is done processing output buffers. This signal is optional.
	/// 
	/// This is *not* implicitly inferred from the return of [`Callbacks::buffer_switch`] / [`Callbacks::buffer_switch_time_info`],
	/// because it might have been called by a thread that doesn't allow processing within the callback.
	/// 
	/// # Caveats
	/// Drivers which directly expose DMA mappings to the buffer callbacks usually have no use for this signal,
	/// and might leave this function unimplemented ([`ResultCode::NOT_PRESENT`]).
	/// This is not fatal, it just means that calls to this function are redundant.
	/// Take care not to "error out" unnecessarily in this case.
	fn output_ready(&self) -> crate::Result<()>;

	/// The returned [`Iterator`]'s length is guaranteed to match that of `channels`.
	/// # Safety
	/// * `callbacks` must outlive the created buffers.
	/// * Derefs of the returned buffer pointers must not.
	/// # Remarks
	/// This function is kept C-style because providing safe abstractions for it
	/// is very difficult to do without getting highly opinionated. (Help wanted!)
	unsafe fn create_buffers(
		&self,
		channels: impl IntoIterator<Item=ChannelId>,
		buffer_size: c_long,
		callbacks: *const Callbacks
	) -> crate::Result<impl Iterator<Item=[*mut c_void; 2]>>;
	
	/// A very unfortunate name. 
	/// This function has nothing to do with the async concurrency model,
	/// it merely provides an avenue for extending ASIO in the future.
	fn future<T: AsioFuture>(&self, param: &mut T::Param) -> crate::Result<()>;
}

/// Metadata of an ASIO driver, retrieved from the system registry via [`Self::enumerate`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Metadata {
	pub clsid: GUID,
	pub description: HSTRING,
}

impl Metadata {
	/// Gathers the metadata of all ASIO drivers currently registered in the system.
	/// Malformed keys are silently ignored.
	/// 
	/// This is [`azo`](crate)'s "starting point".
	pub fn enumerate() -> WinResult<Vec<Self>> {
		let software_key = windows_registry::LOCAL_MACHINE.open("SOFTWARE\\ASIO")?;
			
		let drivers =
			software_key
			.keys()?
			.filter_map(|driver_key_name| {
				let driver_key = software_key.open(&driver_key_name).ok()?;
				Self::from_registry(&driver_key).ok()
			})
			.collect();
		
		Ok(drivers)
	}
	
	fn from_registry(key: &windows_registry::Key) -> WinResult<Self> {
		let clsid =
			key
			.get_string("clsid")?
			.trim_matches(['{', '}'])
			.try_into()?;
		
		let description =
			key
			.get_hstring("description")?;
		
		Ok(Self { clsid, description })
	}
}

/// A safe, [`Clone`]able handle to a driver instance.
/// This type is ! [`Send`] because the driver instance lives in a single-threaded COM apartment.
/// [`crate::Host`] provides the necessary machinery to get around this limitation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SafeHandle(UnsafeHandle, COMInit); // significant drop-order!

impl SafeHandle {
	pub fn new(clsid: &GUID) -> WinResult<Self> {
		let com = COMInit::new()?;
		let inner = unsafe { UnsafeHandle::new(clsid) }?;
		Ok(Self(inner, com))
	}
	
	/// # Safety
	/// The caller must ensure that the returned handle and derivatives do not outlive the driver instance.
	#[must_use]
	pub const unsafe fn as_unsafe(&self) -> &UnsafeHandle {
		&self.0
	}
}

// can't use Deref as that would provide access to its `Clone` implementation without ever having to commit to the API contract
impl Driver for SafeHandle {
	fn init              (&self, window_handle: Option<HWND>   ) -> bool                               { self.0.init              (window_handle) }
	fn name              (&self                                ) -> CString                            { self.0.name              (             ) }
	fn version           (&self                                ) -> DriverVersion                      { self.0.version           (             ) }
	fn last_error        (&self                                ) -> CString                            { self.0.last_error        (             ) }
	fn start             (&self                                ) -> crate::Result<()>                  { self.0.start             (             ) }
	fn stop              (&self                                ) -> crate::Result<()>                  { self.0.stop              (             ) }
	fn channel_counts    (&self                                ) -> crate::Result<ChannelCounts>       { self.0.channel_counts    (             ) }
	fn latencies         (&self                                ) -> crate::Result<Latencies>           { self.0.latencies         (             ) }
	fn buffer_size       (&self                                ) -> crate::Result<BufferSize>          { self.0.buffer_size       (             ) }
	fn can_sample_rate   (&self, sample_rate: SampleRate       ) -> crate::Result<()>                  { self.0.can_sample_rate   (sample_rate  ) }
	fn get_sample_rate   (&self                                ) -> crate::Result<SampleRate>          { self.0.get_sample_rate   (             ) }
	fn set_sample_rate   (&self, sample_rate: SampleRate       ) -> crate::Result<()>                  { self.0.set_sample_rate   (sample_rate  ) }
	fn clock_sources     (&self                                ) -> crate::Result<Vec<ClockSource>>    { self.0.clock_sources     (             ) }
	fn set_clock_source  (&self, clock_source: ClockSourceIndex) -> crate::Result<()>                  { self.0.set_clock_source  (clock_source ) }
	fn sample_position   (&self                                ) -> crate::Result<SamplePosition>      { self.0.sample_position   (             ) }
	fn channel_info      (&self, channel_id: ChannelId         ) -> crate::Result<ChannelInfoResponse> { self.0.channel_info      (channel_id   ) }
	fn dispose_buffers   (&self                                ) -> crate::Result<()>                  { self.0.dispose_buffers   (             ) }
	fn open_control_panel(&self                                ) -> crate::Result<()>                  { self.0.open_control_panel(             ) }
	fn output_ready      (&self                                ) -> crate::Result<()>                  { self.0.output_ready      (             ) }
	
	unsafe fn create_buffers(
		&self,
		channels   : impl IntoIterator<Item=ChannelId>,
		buffer_size: c_long,
		callbacks  : *const Callbacks
	) -> crate::Result<impl Iterator<Item=[*mut c_void; 2]>> {
		unsafe { self.0.create_buffers(channels, buffer_size, callbacks) }
	}
	
	fn future<T: AsioFuture>(&self, param: &mut T::Param) -> crate::Result<()> {
		self.0.future::<T>(param)
	}
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsafeHandle(pub IIASIORedecl);

impl UnsafeHandle {
	/// # Safety
	/// The caller must ensure that COM
	/// * is initialized on this thread
	/// * stays that way until this handle and all its clones got dropped
	pub unsafe fn new(guid: &GUID) -> WinResult<Self> {
		// Created as `IUnknown` because windows-rs binds this function in
		// a way where the IID is acquired from a trait-associated constant,
		// which is impossible to implement for `IIASIORedecl` (see its doc comment)
		let i_unknown: IUnknown = unsafe { CoCreateInstance(guid, None, CLSCTX_SERVER as _) }?;

		// The aforementioned binding limitation also applies to `.cast()`.
		// Luckily, the underlying `.query()` is public, which enables the following work-around:
		unsafe { cast_decoupled::<IIASIORedecl>(&i_unknown, guid) }
		.map(Self)
	}

	#[must_use]
	pub const fn from_raw(raw: IIASIORedecl) -> Self {
		Self(raw)
	}
}

impl Driver for UnsafeHandle {    
	fn init(&self, main_window_handle: Option<HWND>) -> bool {
		let sys_ref = main_window_handle.unwrap_or_default(); 

		unsafe { self.0.init(sys_ref.0) }
		.try_into()
		.unwrap_or(false)
	}

	fn name(&self) -> CString {
		let mut buf = [0_u8; 32];
		unsafe { self.0.get_driver_name(buf.as_mut_ptr()); }
		cstring_from_bytes_until_nul(&buf)
	}

	fn version(&self) -> DriverVersion {
		unsafe { self.0.get_driver_version() }
	}

	fn last_error(&self) -> CString {
		let mut buf = [0_u8; 124];
		unsafe { self.0.get_error_message(buf.as_mut_ptr()); }
		cstring_from_bytes_until_nul(&buf)
	}
	
	fn start(&self) -> crate::Result<()> {
		unsafe { self.0.start() }
		.to_result()
	}
	fn stop(&self) -> crate::Result<()> {
		unsafe { self.0.stop() }
		.to_result()
	}

	fn channel_counts(&self) -> crate::Result<ChannelCounts> {
		let mut in_ = MaybeUninit::uninit();
		let mut out = MaybeUninit::uninit();
		
		unsafe { self.0.get_channels(in_.as_mut_ptr(), out.as_mut_ptr()) }
    	.to_result_with(|| ChannelCounts {
			in_: unsafe { in_.assume_init() },
			out: unsafe { out.assume_init() }
		})
	}

	fn latencies(&self) -> crate::Result<Latencies> {
		let mut in_ = MaybeUninit::uninit();
		let mut out = MaybeUninit::uninit();
		
		unsafe { self.0.get_latencies(in_.as_mut_ptr(), out.as_mut_ptr()) }
    	.to_result_with(|| Latencies {
			in_: unsafe { in_.assume_init() },
			out: unsafe { out.assume_init() }
		})
	}

	fn buffer_size(&self) -> crate::Result<BufferSize> {
		let mut min         = MaybeUninit::uninit();
		let mut max         = MaybeUninit::uninit();
		let mut preferred   = MaybeUninit::uninit();
		let mut granularity = MaybeUninit::uninit();
		
		unsafe {
			self.0.get_buffer_size(
				min        .as_mut_ptr(),
				max        .as_mut_ptr(),
				preferred  .as_mut_ptr(),
				granularity.as_mut_ptr()
			)
		}
    	.to_result()
    	.map(|()| BufferSize {
			min        : unsafe { min        .assume_init() },
			max        : unsafe { max        .assume_init() },
			preferred  : unsafe { preferred  .assume_init() },
			granularity: unsafe { granularity.assume_init() }
				.pipe(NonZeroI32::new)
				.map(Granularity::from)
		})
	}

	fn can_sample_rate(&self, sample_rate: SampleRate) -> crate::Result<()> {
		unsafe { self.0.can_sample_rate(sample_rate) }
    	.to_result()
	}
	
	fn get_sample_rate(&self) -> crate::Result<SampleRate> {
		let mut sample_rate = MaybeUninit::uninit();

		unsafe { self.0.get_sample_rate(sample_rate.as_mut_ptr()) }
    	.to_result_with(|| unsafe { sample_rate.assume_init() })
	}

	fn set_sample_rate(&self, sample_rate: SampleRate) -> crate::Result<()> {
		unsafe { self.0.set_sample_rate(sample_rate) }
		.to_result()
	}

	#[expect(clippy::panic_in_result_fn, reason = "invalid driver behaviour")]
	fn clock_sources(&self) -> crate::Result<Vec<ClockSource>> {
		let mut count = 1; // on input this is the # of requested items
		let mut first = MaybeUninit::uninit();
		
		unsafe { self.0.get_clock_sources(first.as_mut_ptr(), &raw mut count) }
		.to_result()?;
	
		match count {
			0   => Ok(vec![]),
			1   => Ok(vec![unsafe { first.assume_init() }]),
			2.. => {
				let mut all = Vec::<ClockSource>::with_capacity(count as _);
				
				unsafe { self.0.get_clock_sources(all.spare_capacity_mut().as_mut_ptr().cast(), &raw mut count) }
				.to_result()?;
			
				unsafe { all.set_len(count as _); }
				Ok(all)
			}
			neg => panic!("driver reported negative number of clock sources ({neg})")
		}
	}

	/// Selects a [`ClockSource`], as enumerated via [`Self::clock_sources`]
	fn set_clock_source(&self, clock_source: ClockSourceIndex) -> crate::Result<()> {
		unsafe { self.0.set_clock_source(clock_source) }
    	.to_result()
	}

	fn sample_position(&self) -> crate::Result<SamplePosition> {
		let mut position   = MaybeUninit::uninit();
		let mut time_stamp = MaybeUninit::uninit();
		
		unsafe { self.0.get_sample_position(position.as_mut_ptr(), time_stamp.as_mut_ptr()) }
		.to_result_with(|| SamplePosition {
			position  : unsafe { position  .assume_init() }.into(),
			time_stamp: unsafe { time_stamp.assume_init() }.into()
		})
	}

	fn channel_info(&self, channel_id: ChannelId) -> crate::Result<ChannelInfoResponse> {
		let mut info =
			ChannelInfo {
				channel: channel_id.index,
				is_input: channel_id.input.into(),
				..unsafe { mem::zeroed() }
			};
		unsafe { self.0.get_channel_info(&raw mut info) }
    	.to_result_with(|| info.into())
	}

	unsafe fn create_buffers(
		&self,
		channels   : impl IntoIterator<Item=ChannelId>,
		buffer_size: c_long,
		callbacks  : *const Callbacks
	) -> crate::Result<impl Iterator<Item=[*mut c_void; 2]>> {
		let mut infos =
			channels
			.into_iter()
			.map(|ChannelId { input, index }|
				BufferInfo {
				    is_input: input.into(),
				    channel_num: index,
				    buffers: [ptr::null_mut(); 2]
				}
			)
			.collect::<Vec<_>>();
		
		unsafe { self.0.create_buffers(infos.as_mut_ptr(), infos.len() as _, buffer_size, callbacks.cast_mut()) }
    	.to_result_with(||
			infos
			.into_iter()
			.map(|info| info.buffers)
		)
	}

	fn dispose_buffers(&self) -> crate::Result<()> {
		unsafe { self.0.dispose_buffers() }
    	.to_result()
	}

	fn open_control_panel(&self) -> crate::Result<()> {
		unsafe { self.0.control_panel() }
		.to_result()
	}

	fn future<T: AsioFuture>(&self, param: &mut T::Param) -> crate::Result<()> {
		let selector = T::SELECTOR;
		let opt = ptr::from_mut(param).cast();
		
		unsafe { self.0.future(selector, opt) }
		.to_result()
	}
	
	fn output_ready(&self) -> crate::Result<()> {
		unsafe { self.0.output_ready() }
		.to_result()
	}
}