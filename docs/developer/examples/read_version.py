"""Python 3.9+. Loopback only. No proxy, redirects, retries or device access."""
import http.client
import json
import sys

conn = http.client.HTTPConnection("127.0.0.1", int(sys.argv[1]) if len(sys.argv)>1 else 7878,timeout=5)
try:
    conn.request("POST", "/v1/invoke", json.dumps({"method":"system.version","params":{}}),
                 {"Content-Type":"application/json"})
    response = conn.getresponse()
    data = json.loads(response.read(65536))
    if response.status != 200 or data.get("ok") is not True or data.get("cmd") != "system.version":
        raise RuntimeError(data.get("error",response.status))
    print(data["data"]["version"])
finally:
    conn.close()
