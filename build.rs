fn main() {
	let mut builder = windows_bindgen::builder();
		
	builder.filters([
		"CoInitializeEx",
		"COINIT_APARTMENTTHREADED",
		"CoCreateInstance",
		"CLSCTX_SERVER",
		"E_POINTER",
		"HWND",
		"CoUninitialize"
	]);
	
	if cfg!(feature = "host") {
		builder.filters([
			"GetMessageW",
			"DispatchMessageW",
			"SendMessageW",
			"PostMessageW",
			"WM_APP",
			"WM_CLOSE",
			"WM_DESTROY",
			"GetModuleHandleW",
			"RegisterClassW",
			"CreateWindowExW",
			"HWND_MESSAGE",
			"PostQuitMessage",
			"DefWindowProcW",
			"SetWindowLongPtrW",
			"GetWindowLongPtrW",
			"GWLP_USERDATA"
		]);
	}
	
	builder
    .full()
	.dead_code()
	.write();
}