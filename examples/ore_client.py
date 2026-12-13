"""
ore_client.py - Lightweight Python client for the Ore Kernel API.

Usage:
    from ore_client import OreClient

    ore = OreClient()
    response = ore.run("qwen2.5:0.5b", "Hello, world!")
    print(response)
"""

import os
import sys
import requests
from pathlib import Path

# ─── Configuration ───────────────────────────────────────────────

ORE_BASE_URL = os.environ.get("ORE_URL", "http://127.0.0.1:6767")

def get_ore_dir() -> Path:
    # 1. Custom Environment Variable
    if "ORE_DIR" in os.environ:
        return Path(os.environ["ORE_DIR"])
        
    # 2. Iteratively search upwards for Workspace Root
    current = Path.cwd()
    while current != current.parent:
        if (current / "ore.toml").exists():
            return current
        current = current.parent

    # 3. Global Fallback (~/.ore)
    home = Path.home()
    ore_path = home / ".ore"
    if not ore_path.exists():
        ore_path.mkdir(parents=True, exist_ok=True)
        
    return ore_path


class OreClient:
    """Minimal HTTP client for the Ore Kernel."""

    def __init__(self, base_url: str = None):
        self.base_url = (base_url or ORE_BASE_URL).rstrip("/")
        self.token = self._read_token()
        self.headers = {
            "Authorization": f"Bearer {self.token}",
            
            "Content-Type": "application/json",
        }

    # ─── Authentication ──────────────────────────────────────────

    def _read_token(self) -> str:
        token_path = get_ore_dir() / "ore-kernel.token"
        try:
            with open(token_path, "r") as f:
                return f.read().strip()
        except FileNotFoundError:
            print(f"ERROR: Could not find token at {token_path}.")
            print("Make sure the Ore Kernel is running (cargo run -p ore-server).")
            sys.exit(1)

    # ─── Inference ───────────────────────────────────────────────

    def run(self, model: str, prompt: str, app_id: str = "openclaw", stream: bool = False) -> str:
        """Executes a prompt against the Ore Kernel."""
        payload = {
            "app_id": app_id,
            "model": model,
            "prompt": prompt
        }
        
        response = requests.post(f"{self.base_url}/run", json=payload, headers=self.headers, stream=True)
        
        if response.status_code != 200:
            print(f"\n[!] ORE KERNEL ERROR: {response.status_code}")
            print(response.text)
            return response.text

        full_text = ""
        
        for chunk in response.iter_content(chunk_size=1024):
            if chunk:
                text_chunk = chunk.decode('utf-8', errors='replace')
                
                if stream:
                    # Print to terminal without a newline, and flush immediately
                    print(text_chunk, end="", flush=True)
                
                full_text += text_chunk
                
        if stream:
            print() 
            
        return full_text

    def ask(self, prompt: str, app_id: str = "openclaw") -> str:
        """POST /infer - Stateful agent turn (firewall + Auto-RAG + SSD paging).

        The prompt goes in the JSON body, verbatim: no URL length limit, and
        underscores in code identifiers are preserved.
        """
        r = requests.post(
            f"{self.base_url}/infer",
            json={"prompt": prompt},
            headers={**self.headers, "X-App-ID": app_id},
        )
        r.raise_for_status()
        return r.text

    # ─── System ──────────────────────────────────────────────────

    def health(self) -> str:
        """GET /health - Kernel health check."""
        r = requests.get(f"{self.base_url}/health", headers=self.headers)
        r.raise_for_status()
        return r.text

    def ps(self) -> str:
        """GET /ps - Models in VRAM."""
        r = requests.get(f"{self.base_url}/ps", headers=self.headers)
        r.raise_for_status()
        return r.text

    def ls(self) -> str:
        """GET /ls - Models on disk."""
        r = requests.get(f"{self.base_url}/ls", headers=self.headers)
        r.raise_for_status()
        return r.text

    def agents(self) -> str:
        """GET /agents - Agent security dashboard."""
        r = requests.get(f"{self.base_url}/agents", headers=self.headers)
        r.raise_for_status()
        return r.text

    def load(self, model: str) -> str:
        """GET /load/:model - Pre-load model into VRAM."""
        r = requests.get(f"{self.base_url}/load/{model}", headers=self.headers)
        r.raise_for_status()
        return r.text

    def expel(self, model: str) -> str:
        """GET /expel/:model - Evict model from VRAM."""
        r = requests.get(f"{self.base_url}/expel/{model}", headers=self.headers)
        r.raise_for_status()
        return r.text

    def clear(self, app_id: str) -> str:
        """GET /clear/:app_id - Wipe agent swap memory."""
        r = requests.get(f"{self.base_url}/clear/{app_id}", headers=self.headers)
        r.raise_for_status()
        return r.text

    # ─── IPC: Semantic Bus ───────────────────────────────────────

    def ipc_share(
        self,
        source_app: str,
        target_pipe: str,
        knowledge_text: str,
        chunk_size: int = 100,
        chunk_overlap: int = 20,
    ) -> str:
        """POST /ipc/share - Write knowledge to a Semantic Bus pipe."""
        r = requests.post(
            f"{self.base_url}/ipc/share",
            json={
                "source_app": source_app,
                "target_pipe": target_pipe,
                "knowledge_text": knowledge_text,
                "chunk_size": chunk_size,
                "chunk_overlap": chunk_overlap,
            },
            headers=self.headers,
        )
        r.raise_for_status()
        return r.text

    def ipc_search(
        self,
        source_app: str,
        target_pipe: str,
        query: str,
        top_k: int = 3,
        filter_app: str = None,
    ) -> list:
        """POST /ipc/search - Search a Semantic Bus pipe."""
        payload = {
            "source_app": source_app,
            "target_pipe": target_pipe,
            "query": query,
            "top_k": top_k,
        }
        if filter_app:
            payload["filter_app"] = filter_app

        r = requests.post(
            f"{self.base_url}/ipc/search",
            json=payload,
            headers=self.headers,
        )
        r.raise_for_status()
        return r.json()

    # ─── IPC: Message Bus ────────────────────────────────────────

    def ipc_send(self, from_app: str, to_app: str, payload: str) -> str:
        """POST /ipc/send - Send a direct agent message."""
        import time

        r = requests.post(
            f"{self.base_url}/ipc/send",
            json={
                "from_app": from_app,
                "to_app": to_app,
                "payload": payload,
                "timestamp": int(time.time()),
            },
            headers=self.headers,
        )
        r.raise_for_status()
        return r.text

    def ipc_listen(self, app_id: str) -> dict | None:
        """GET /ipc/listen/:app_id - Poll for incoming messages."""
        r = requests.get(
            f"{self.base_url}/ipc/listen/{app_id}",
            headers=self.headers,
        )
        r.raise_for_status()
        return r.json()

    # ─── Network ─────────────────────────────────────────────────

    def net_fetch(self, app_id: str, url: str, method: str = "GET", headers: dict = None, body: str = None) -> dict:
        """POST /net/fetch - HTTP request through the kernel's egress firewall.

        The agent's [network] manifest rules decide what is reachable. Returns
        {"status", "status_text", "headers", "body"}; raises on a refusal
        (401 unknown agent, 403 firewall, 413 body over 10 MiB, 502 upstream failure).
        """
        payload = {"app_id": app_id, "url": url, "method": method}
        if headers:
            payload["headers"] = headers
        if body is not None:
            payload["body"] = body
        r = requests.post(f"{self.base_url}/net/fetch", json=payload, headers=self.headers)
        r.raise_for_status()
        return r.json()

    def execute(self, app_id: str, tool_name: str = None, args: list = None, input_data: str = None, language: str = None, script: str = None, dependencies: list = None) -> str:
        """POST /execute - Runs code securely in the WASM Sandbox."""
        payload = {"app_id": app_id}
        if tool_name: payload["tool_name"] = tool_name
        if args: payload["args"] = args
        if input_data: payload["input_data"] = input_data
        if language: payload["language"] = language
        if script: payload["script"] = script
        if dependencies: payload["dependencies"] = dependencies
        r = requests.post(
            f"{self.base_url}/execute",
            json=payload,
            headers=self.headers,
        )
        return r.text

    # ORE-RPC: Binary Memcpy & Stateful Actors
    def rpc(
        self,
        app_id: str,
        tool_or_uri: str,
        func_name: str,
        payload: bytes = b"",
    ) -> bytes:
        """POST /rpc - Invokes an ORE-RPC function on a Stateless Tool or Stateful Actor URI."""
        if isinstance(payload, str):
            payload = payload.encode("utf-8")
        headers = {
            "Authorization": f"Bearer {self.token}",
            "Content-Type": "application/octet-stream",
            "X-App-ID": app_id,
            "X-Func-Name": func_name,
        }
        if tool_or_uri.startswith("ore://"):
            headers["X-Resource-URI"] = tool_or_uri
        else:
            headers["X-Tool-Name"] = tool_or_uri.removesuffix(".wasm")

        r = requests.post(f"{self.base_url}/rpc", data=payload, headers=headers)
        r.raise_for_status()
        return r.content

    def rpc_spawn(self, app_id: str, tool_name: str) -> str:
        """POST /rpc/spawn - Spawns a persistent Stateful Actor in RAM and returns its CapabilityUri."""
        headers = {
            "Authorization": f"Bearer {self.token}",
            "X-App-ID": app_id,
            "X-Tool-Name": tool_name.removesuffix(".wasm"),
        }
        r = requests.post(f"{self.base_url}/rpc/spawn", headers=headers)
        r.raise_for_status()
        return r.text.strip()

    def rpc_close(self, uri_or_id: str) -> str:
        """DELETE /rpc/res/:id - Fast-path RAII drop to close a Stateful Actor."""
        res_id = uri_or_id.split("/res/")[-1] if "/res/" in uri_or_id else uri_or_id
        r = requests.delete(f"{self.base_url}/rpc/res/{res_id}", headers=self.headers)
        r.raise_for_status()
        return r.text

# ─── CLI Quick Test ──────────────────────────────────────────────

if __name__ == "__main__":
    ore = OreClient()
    print(ore.health())
