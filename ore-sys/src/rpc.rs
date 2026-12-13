//! ORE-RPC: Remote Procedure Call SDK for Isolated WebAssembly Sandboxes.
//! This allows Sandbox A to execute a function in Sandbox B using zero-overhead Kernel memcpy.

// Automatically allocates a buffer for the Kernel to write into, and returns the pointer.
#[unsafe(no_mangle)]
pub extern "C" fn ore_alloc(size: u32) -> u32 {
    let mut buf = std::vec::Vec::<u8>::with_capacity(size as usize);
    let ptr = buf.as_mut_ptr();
    core::mem::forget(buf);
    ptr as u32
}

// Allows the Kernel to free the buffer after it's been processed.
#[unsafe(no_mangle)]
pub extern "C" fn ore_free(ptr: u32, size: u32) {
    unsafe {
        let _ = std::vec::Vec::from_raw_parts(ptr as *mut u8, 0, size as usize);
    }
}

// Raw Syscall Import from ORE Kernel
#[link(wasm_import_module = "env")]
unsafe extern "C" {
    // <-- FIXED: Rust 2024 requires 'unsafe extern "C"'
    pub fn ore_rpc_call(
        tool_name_ptr: *const u8,
        tool_name_len: u32,
        func_name_ptr: *const u8,
        func_name_len: u32,
        data_ptr: *const u8,
        data_len: u32,
    ) -> u64;
}

/// Calls an isolated WASM Sandbox (Tool) and passes a strongly-typed Rust struct via Binary Memcpy.
pub fn call_rpc<T: serde::Serialize, R: serde::de::DeserializeOwned>(
    tool: &str,
    func: &str,
    payload: &T,
) -> Result<R, &'static str> {
    let tool_bytes = tool.as_bytes();
    let func_bytes = func.as_bytes();

    // The SDK automatically serializes the struct into a packed binary slice ([u8])
    let input_bytes = bincode::serialize(payload).map_err(|_| "Failed to serialize RPC payload")?;

    // Trap to the Ore Kernel.
    // The Kernel will boot the tool, memcpy the bytes, execute the function, and memcpy the result back.
    let packed = unsafe {
        ore_rpc_call(
            tool_bytes.as_ptr(),
            tool_bytes.len() as u32,
            func_bytes.as_ptr(),
            func_bytes.len() as u32,
            input_bytes.as_ptr(),
            input_bytes.len() as u32,
        )
    };

    if packed == 0 {
        return Err("RPC Call failed inside ORE Kernel");
    }

    // Decode the Kernel's returned pointer and length
    let out_ptr = (packed >> 32) as *mut u8;
    let out_len = (packed & 0xFFFFFFFF) as usize;
    let out_slice = unsafe { core::slice::from_raw_parts(out_ptr, out_len) };

    // Deserialize the binary payload back into a Rust struct
    let result: R =
        bincode::deserialize(out_slice).map_err(|_| "Failed to deserialize RPC response")?;

    // Free the memory that the ORE Kernel allocated inside OUR sandbox!
    unsafe {
        let _ = std::vec::Vec::from_raw_parts(out_ptr, 0, out_len);
    }

    Ok(result)
}

/// The ORE-RPC Export Macro
/// Use this inside Sandbox to expose a Rust function to other isolated Sandboxes.
#[macro_export]
macro_rules! ore_rpc_export {
    (
        fn $name:ident($arg:ident: $arg_ty:ty) -> $ret_ty:ty {
            $($body:tt)*
        }
    ) => {
        #[unsafe(no_mangle)]
        pub extern "C" fn $name(ptr: u32, len: u32) -> u64 {
            let slice = unsafe { core::slice::from_raw_parts(ptr as *mut u8, len as usize) };

            // Rehydrate the Rust struct
            let $arg: $arg_ty = bincode::deserialize(slice).expect("RPC Deserialize failed");

            // Execute the isolated logic
            let result: $ret_ty = { $($body)* };

            // Prevent Vector Capacity Undefined Behavior (UB)!
            // We convert the Vec<u8> into a Box<[u8]> to drop excess capacity,
            // guaranteeing that Length == Capacity when the Kernel frees it.
            let out_bytes = bincode::serialize(&result)
                .expect("RPC Serialize failed")
                .into_boxed_slice();

            let out_ptr = out_bytes.as_ptr() as u64;
            let out_len = out_bytes.len() as u64;

            // Hand ownership to the Ore Kernel
            core::mem::forget(out_bytes);

            (out_ptr << 32) | out_len
        }
    };
}
