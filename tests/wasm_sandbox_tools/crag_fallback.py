import sys
import json
import urllib.parse
import re
import _ore  # The native C-extension baked into system-py.wasm!

def main():
    # 1. Read the low-confidence query passed by the ORE kernel
    query = sys.stdin.read().strip()
    if not query and len(sys.argv) > 1:
        query = sys.argv[-1]
        
    if not query:
        print("CRAG ERROR: No query provided")
        return
        
    # 2. Build the Wikipedia API URL
    params = {
        "action": "query",
        "list": "search",
        "srsearch": query,
        "utf8": "1",
        "format": "json"
    }
    url = f"https://en.wikipedia.org/w/api.php?{urllib.parse.urlencode(params)}"
    
    # 3. Prepare arguments for the C-bridge
    # Wikipedia requires a descriptive User-Agent or it returns 403!
    headers_json = json.dumps({
        "User-Agent": "ore-web-search/1.0.0 (Ore kernel agent; https://github.com/Mahavishnu-K/ore-kernel)", 
        "Accept": "application/json"
    })
    filename = "wiki_crag_result.json"
    
    try:
        # 4. TRAP TO KERNEL: Execute the native network fetch!
        # Signature: _ore.fetch(method, url, headers_json, body_bytes, target_filename)
        status = _ore.fetch("GET", url, headers_json, b"", filename)
        
        if status == 200:
            # The Kernel streamed the response securely into our VFS! Let's read it.
            with open(f"/ore_tmp/{filename}", "r", encoding="utf-8") as f:
                data = json.load(f)
            
            search_results = data.get("query", {}).get("search", [])
            
            if search_results:
                # Grab the snippet and strip Wikipedia's HTML tags
                snippet = search_results[0].get("snippet", "")
                clean_text = re.sub(r'<[^<]+>', '', snippet)
                print(f"CRAG LIVE WIKIPEDIA FINDING: {clean_text}")
            else:
                print(f"CRAG LIVE FINDING: No Wikipedia results found for '{query}'.")
        else:
            print(f"CRAG FETCH ERROR: Kernel returned status code {status} for {url}")
            
    except Exception as e:
        print(f"CRAG TOOL INTERNAL ERROR: {e}")

if __name__ == "__main__":
    main()