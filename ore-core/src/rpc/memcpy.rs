use wasmtime::{AsContext, AsContextMut, Memory};

/// The Physical Bridge between isolated WASM Sandboxes.
/// Handles bounds-checked memory injection/extraction and zero-copy route framing.
pub struct RpcMemcpy;

impl RpcMemcpy {
    /// Securely reads a byte array from a Wasmtime Sandbox.
    /// Fails safely if the pointer or length exceeds the Sandbox's allocated RAM.
    pub fn read_from_guest(
        memory: &Memory,
        store: impl AsContext,
        ptr: u32,
        len: u32,
    ) -> Result<Vec<u8>, String> {
        if len == 0 {
            return Ok(vec![]);
        }

        let mut buffer = vec![0u8; len as usize];
        memory
            .read(store, ptr as usize, &mut buffer)
            .map_err(|e| format!("Memory bounds violation during RPC Read: {}", e))?;

        Ok(buffer)
    }

    /// Securely writes a byte array into a Wasmtime Sandbox.
    /// Fails safely if the payload is larger than the target's allocated buffer.
    pub fn write_to_guest(
        memory: &Memory,
        mut store: impl AsContextMut,
        ptr: u32,
        data: &[u8],
    ) -> Result<(), String> {
        if data.is_empty() {
            return Ok(());
        }

        memory
            .write(&mut store, ptr as usize, data)
            .map_err(|e| format!("Memory bounds violation during RPC Write: {}", e))?;

        Ok(())
    }

    /// Frames a route name and raw binary payload for the universal `ore_rpc_handler(ptr, len) -> u64` entrypoint.
    /// Wire layout: `[ 2 bytes: route_len (u16 LE) | route_name UTF-8 bytes | raw_payload_bytes ]`
    pub fn pack_route_envelope(route_name: &str, payload: &[u8]) -> Vec<u8> {
        let route_bytes = route_name.as_bytes();
        let route_len = route_bytes.len().min(u16::MAX as usize) as u16;
        let mut frame = Vec::with_capacity(2 + route_len as usize + payload.len());
        frame.extend_from_slice(&route_len.to_le_bytes());
        frame.extend_from_slice(&route_bytes[..route_len as usize]);
        frame.extend_from_slice(payload);
        frame
    }

    /// Unpacks a framed `ore_rpc_handler` envelope in $O(1)$ time into `(route_name, payload_slice)`.
    pub fn unpack_route_envelope(frame: &[u8]) -> Option<(&str, &[u8])> {
        if frame.len() < 2 {
            return None;
        }
        let route_len = u16::from_le_bytes([frame[0], frame[1]]) as usize;
        if frame.len() < 2 + route_len {
            return None;
        }
        let route_name = std::str::from_utf8(&frame[2..2 + route_len]).ok()?;
        let payload = &frame[2 + route_len..];
        Some((route_name, payload))
    }

    /// Packs a list of binary items into a batch buffer for `ore_rpc_parallel`:
    /// `[ u32 count (LE) | (u32 item_len (LE), [u8; item_len]) * count ]`
    pub fn pack_batch(items: &[Vec<u8>]) -> Vec<u8> {
        let total_payload: usize = items.iter().map(|b| 4 + b.len()).sum();
        let mut out = Vec::with_capacity(4 + total_payload);
        out.extend_from_slice(&(items.len() as u32).to_le_bytes());
        for item in items {
            out.extend_from_slice(&(item.len() as u32).to_le_bytes());
            out.extend_from_slice(item);
        }
        out
    }

    /// Unpacks a batch buffer from `ore_rpc_parallel` into individual binary payloads.
    pub fn unpack_batch(buf: &[u8]) -> Result<Vec<Vec<u8>>, String> {
        if buf.len() < 4 {
            return Err("Batch buffer too short for count header".to_string());
        }
        let count = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
        let mut cursor = 4usize;
        let mut items = Vec::with_capacity(count.min(4096));

        for _ in 0..count {
            if cursor + 4 > buf.len() {
                return Err("Truncated item length in RPC batch".to_string());
            }
            let len = u32::from_le_bytes([
                buf[cursor],
                buf[cursor + 1],
                buf[cursor + 2],
                buf[cursor + 3],
            ]) as usize;
            cursor += 4;
            if cursor + len > buf.len() {
                return Err("Truncated item payload in RPC batch".to_string());
            }
            items.push(buf[cursor..cursor + len].to_vec());
            cursor += len;
        }
        Ok(items)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_envelope_round_trip() {
        let packed = RpcMemcpy::pack_route_envelope("resize_image", &[1, 2, 3, 4, 5]);
        let (route, payload) = RpcMemcpy::unpack_route_envelope(&packed).unwrap();
        assert_eq!(route, "resize_image");
        assert_eq!(payload, &[1, 2, 3, 4, 5]);
    }

    #[test]
    fn batch_pack_and_unpack_round_trip() {
        let inputs = vec![b"first".to_vec(), vec![], b"third_item".to_vec()];
        let packed = RpcMemcpy::pack_batch(&inputs);
        let unpacked = RpcMemcpy::unpack_batch(&packed).unwrap();
        assert_eq!(inputs, unpacked);
    }
}
