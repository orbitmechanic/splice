#!/usr/bin/env python3
"""Send a prompt file to the DeepSeek chat completions API and write the reply.

Usage: deepseek_request.py <prompt.md> <reply.md> [model]
Reads DEEPSEEK_API_KEY from the environment (source ~/Work/.envrc first).
"""
import json, os, sys, urllib.request

def main() -> int:
    if len(sys.argv) < 3:
        print(__doc__); return 2
    prompt_path, reply_path = sys.argv[1], sys.argv[2]
    model = sys.argv[3] if len(sys.argv) > 3 else "deepseek-flash"
    key = os.environ.get("DEEPSEEK_API_KEY")
    if not key:
        print("DEEPSEEK_API_KEY not set", file=sys.stderr); return 1
    with open(prompt_path, "r", encoding="utf-8") as f:
        prompt = f.read()
    body = json.dumps({
        "model": model,
        "messages": [
            {"role": "system", "content": "You are a precise graphics programmer. Output only the requested code, no prose, no markdown fences."},
            {"role": "user", "content": prompt},
        ],
        "temperature": 0.2,
        "max_tokens": 16000,
    }).encode()
    req = urllib.request.Request(
        "https://api.deepseek.com/chat/completions", data=body,
        headers={"Authorization": f"Bearer {key}", "Content-Type": "application/json"})
    with urllib.request.urlopen(req, timeout=300) as resp:
        data = json.loads(resp.read())
    text = data["choices"][0]["message"]["content"]
    usage = data.get("usage", {})
    with open(reply_path, "w", encoding="utf-8") as f:
        f.write(text)
    print(json.dumps({"model": data.get("model"), "chars": len(text), "usage": usage}))
    return 0

if __name__ == "__main__":
    raise SystemExit(main())
