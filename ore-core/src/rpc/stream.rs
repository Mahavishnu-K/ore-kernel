//! Full-Duplex Backpressured Streaming Hypervisor
//!
//! Provides bi-directional byte streams between isolated WASM sandboxes,
//! or between a WASM sandbox and an external WebSocket/HTTP2 client.
//! Uses Tokio bounded channels to guarantee zero memory flooding.

use dashmap::DashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use tokio::sync::mpsc;

pub const STREAM_BUFFER_CAPACITY: usize = 16;

pub const MAX_STREAM_CHUNK_BYTES: usize = 1024 * 1024;

pub struct StreamEndpoint {
    pub tx: mpsc::Sender<Vec<u8>>,
    pub rx: Mutex<mpsc::Receiver<Vec<u8>>>,
}

pub struct StreamManager {
    endpoints: DashMap<u32, StreamEndpoint>,
    next_id: AtomicU32,
}

impl Default for StreamManager {
    fn default() -> Self {
        Self::new()
    }
}

impl StreamManager {
    pub fn new() -> Self {
        Self {
            endpoints: DashMap::new(),
            next_id: AtomicU32::new(1),
        }
    }

    /// Creates a Full-Duplex paired stream. Returns (Stream ID A, Stream ID B).
    pub fn create_pair(&self) -> (u32, u32) {
        let (tx_a_to_b, rx_b_from_a) = mpsc::channel(STREAM_BUFFER_CAPACITY);
        let (tx_b_to_a, rx_a_from_b) = mpsc::channel(STREAM_BUFFER_CAPACITY);

        let id_a = self.next_id.fetch_add(1, Ordering::SeqCst);
        let id_b = self.next_id.fetch_add(1, Ordering::SeqCst);

        self.endpoints.insert(
            id_a,
            StreamEndpoint {
                tx: tx_a_to_b,
                rx: Mutex::new(rx_a_from_b),
            },
        );

        self.endpoints.insert(
            id_b,
            StreamEndpoint {
                tx: tx_b_to_a,
                rx: Mutex::new(rx_b_from_a),
            },
        );

        (id_a, id_b)
    }

    /// Writes a chunk to the stream. Blocks the caller if the bounded channel is full (Backpressure).
    pub fn write(&self, stream_id: u32, data: Vec<u8>) -> Result<usize, &'static str> {
        let endpoint = self
            .endpoints
            .get(&stream_id)
            .ok_or("Stream not found or closed")?;
        let len = data.len();

        // blocking_send naturally suspends the Wasmtime OS thread until there is room!
        endpoint
            .tx
            .blocking_send(data)
            .map_err(|_| "Stream closed by remote peer")?;

        Ok(len)
    }

    /// Reads a chunk from the stream. Blocks until data is available. Returns 0 on EOF.
    pub fn read(&self, stream_id: u32) -> Result<Vec<u8>, &'static str> {
        let endpoint = self
            .endpoints
            .get(&stream_id)
            .ok_or("Stream not found or closed")?;
        let mut rx = endpoint.rx.lock().unwrap();

        match rx.blocking_recv() {
            Some(data) => Ok(data),
            None => Ok(Vec::new()), // EOF
        }
    }

    pub fn close(&self, stream_id: u32) {
        self.endpoints.remove(&stream_id);
    }
}
