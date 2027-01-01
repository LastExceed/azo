use std::f64::consts::TAU;
use std::io::{self, Cursor, Write};
use std::{iter, thread};
use azo::{Host, driver};
use azo::dto::ChannelId;
use azo::opinionated::FriendlyHandle;
use azo::sys::*;

fn main() {
	let host = Host::new();
	let all = driver::Metadata::enumerate().unwrap();
	
	let driver = host.create_driver(&all[0].clsid).unwrap();
	let driver = FriendlyHandle::new(driver);
	driver.init().unwrap();

	let channel_id = ChannelId { input: false, index: 0 }; // first output channel

	let sample_rate = driver.get_sample_rate().unwrap();
	let sample_type = driver.channel_info(channel_id).unwrap().sample_type;
	let buffer_size = driver.buffer_size().unwrap().preferred;
	dbg!(buffer_size);
	
	let mut sine_wave = create_sine_wave(440.0, sample_rate);
	let write         = get_write_fn(sample_type);
	
	let _container =
		driver
		.prepare(
			[channel_id],
			buffer_size,
			move |_time, buffers: &mut [&mut [u8]], direct_process: bool| {
				if !direct_process {
					return;
				}
				
				let mut cursor = Cursor::new(&mut *buffers[0]);

				for _ in 0..buffer_size {
					let sample = sine_wave.next().unwrap(); // The iter is infinte
					write(sample, &mut cursor).unwrap(); // `buf_slice` is sized accordingly
				}
			},
			|_selector, _value, _message, _opt| Bool::FALSE.0, // pretend to be an ASIO 1.0 host for simplicity
			|_new_rate| {}
		)
		.unwrap();
	
	driver.start().unwrap();
	
	thread::park();
}

/// Creates an infinite iterator over the samples of a sine wave.
fn create_sine_wave(frequency: f64, sample_rate: f64) -> impl Iterator<Item=f64> {
	let mut phase = 0.0;
	
	iter::from_fn(move || {
		phase += frequency / sample_rate;
		phase %= 1.0;

		Some((phase * TAU).sin())
	})
}

/// Writes a single sample, converted to the driver's native sample format.
type WriteFn = fn(f64, &mut Cursor<&mut [u8]>) -> io::Result<()>;

fn get_write_fn(sample_type: SampleType) -> WriteFn {
	const I18_MAX: i32 = 0x00_01_FF_FF;
	const I20_MAX: i32 = 0x00_07_FF_FF;
	const I24_MAX: i32 = 0x00_7F_FF_FF;

	match sample_type {
		SampleType::PCM_I16_MSB    => |sample, dst| dst.write_all(&((i16::MAX as f64 * sample) as i16).to_be_bytes()     ),
		SampleType::PCM_I24_MSB    => |sample, dst| dst.write_all(&(( I24_MAX as f64 * sample) as i32).to_be_bytes()[1..]),
		SampleType::PCM_I32_MSB    => |sample, dst| dst.write_all(&((i32::MAX as f64 * sample) as i32).to_be_bytes()     ),
		SampleType::PCM_F32_MSB    => |sample, dst| dst.write_all(&(                   sample  as f32).to_be_bytes()     ),
		SampleType::PCM_F64_MSB    => |sample, dst| dst.write_all(&                    sample         .to_be_bytes()     ),
		SampleType::PCM_I32_MSB_16 => |sample, dst| dst.write_all(&((i16::MAX as f64 * sample) as i32).to_be_bytes()     ),
		SampleType::PCM_I32_MSB_18 => |sample, dst| dst.write_all(&(( I18_MAX as f64 * sample) as i16).to_be_bytes()     ),
		SampleType::PCM_I32_MSB_20 => |sample, dst| dst.write_all(&(( I20_MAX as f64 * sample) as i16).to_be_bytes()     ),
		SampleType::PCM_I32_MSB_24 => |sample, dst| dst.write_all(&(( I24_MAX as f64 * sample) as i32).to_be_bytes()     ),
		SampleType::PCM_I16_LSB    => |sample, dst| dst.write_all(&((i16::MAX as f64 * sample) as i16).to_le_bytes()     ),
		SampleType::PCM_I24_LSB    => |sample, dst| dst.write_all(&(( I24_MAX as f64 * sample) as i32).to_le_bytes()[..3]),
		SampleType::PCM_I32_LSB    => |sample, dst| dst.write_all(&((i32::MAX as f64 * sample) as i32).to_le_bytes()     ),
		SampleType::PCM_F32_LSB    => |sample, dst| dst.write_all(&(                   sample  as f32).to_le_bytes()     ),
		SampleType::PCM_F64_LSB    => |sample, dst| dst.write_all(&                    sample         .to_le_bytes()     ),
		SampleType::PCM_I32_LSB_16 => |sample, dst| dst.write_all(&((i16::MAX as f64 * sample) as i32).to_le_bytes()     ),
		SampleType::PCM_I32_LSB_18 => |sample, dst| dst.write_all(&(( I18_MAX as f64 * sample) as i16).to_le_bytes()     ),
		SampleType::PCM_I32_LSB_20 => |sample, dst| dst.write_all(&(( I20_MAX as f64 * sample) as i16).to_le_bytes()     ),
		SampleType::PCM_I32_LSB_24 => |sample, dst| dst.write_all(&(( I24_MAX as f64 * sample) as i32).to_le_bytes()     ),
		
		SampleType::DSD_I8_LSB_1 |
		SampleType::DSD_I8_MSB_1 |
		SampleType::DSD_I8_NER_8 => unimplemented!(),
		
		_ => panic!("unknown sample type")
	}
}