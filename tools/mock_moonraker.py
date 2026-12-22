"""A stand-in for the Sonic Pad's Moonraker, for testing upload and the
printer monitor without a printer. Each port plays one situation:

  7125  ready and printing; uploads are accepted (logged to the file given)
  7126  Klipper not connected (503 "Klippy Host not connected")
  7127  Klipper shut down (MCU shutdown) and the print in the error state
  7128  uploads refused ("File currently in use")
  7129  a plain web server that isn't Moonraker (HTML 404)

Run:   python3 tools/mock_moonraker.py [uploads.jsonl]
Then:  CR30_MOCK=1 CR30_MOONRAKER=127.0.0.1 cargo test -p cr30-gui -- --ignored
"""
import http.server, json, os, sys, io
from email.parser import BytesParser
from email.policy import HTTP
class H(http.server.BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def send_json(self, obj, code=200):
        b=json.dumps(obj).encode(); self.send_response(code)
        self.send_header('Content-Type','application/json'); self.send_header('Content-Length',str(len(b))); self.end_headers(); self.wfile.write(b)
    def mode(self): return self.server.server_address[1]
    def do_GET(self):
        m=self.mode()
        if m==7129:
            b=b'<html>404 Not Found</html>'; self.send_response(404); self.send_header('Content-Length',str(len(b))); self.end_headers(); self.wfile.write(b); return
        if m==7126:
            return self.send_json({"error":{"code":503,"message":"Klippy Host not connected","traceback":""}},503)
        if m==7127 and self.path.startswith('/printer/info'):
            return self.send_json({"result":{"state":"shutdown","state_message":"MCU 'mcu' shutdown: Timer too close\nOnce the underlying issue is corrected, use the\n\"FIRMWARE_RESTART\" command to reset the firmware."}})
        if self.path.startswith('/printer/objects/query'):
            st="error" if m==7127 else "printing"
            return self.send_json({"result":{"eventtime":1,"status":{"print_stats":{"state":st,"filename":"part.gcode","print_duration":120.0,"message":"MCU 'mcu' shutdown: Timer too close" if m==7127 else ""},"display_status":{"progress":0.3,"message":None},"extruder":{"temperature":24.0 if m==7127 else 214.8,"target":0.0 if m==7127 else 215.0},"heater_bed":{"temperature":23.0,"target":0.0},"gcode_move":{"speed_factor":1.0},"virtual_sdcard":{"progress":0.3}}}})
        if self.path.startswith('/server/history/list'):
            return self.send_json({"result":{"count":0,"jobs":[]}})
        if self.path.startswith('/server/job_queue/status'):
            return self.send_json({"result":{"queued_jobs":[],"queue_state":"ready"}})
        if self.path.startswith('/server/webcams/list'):
            return self.send_json({"result":{"webcams":[]}})
        if self.path.startswith('/printer/info'):
            self.send_json({"result":{"state":"ready","state_message":"Printer is ready"}})
        else: self.send_json({"error":{"code":404,"message":"Not Found"}},404)
    def do_POST(self):
        if self.mode()==7128:
            n=int(self.headers['Content-Length']); self.rfile.read(n)
            return self.send_json({"error":{"code":400,"message":"File currently in use"}},400)
        if self.path.startswith('/server/files/upload'):
            n=int(self.headers['Content-Length']); body=self.rfile.read(n)
            ct=self.headers['Content-Type']
            msg=BytesParser(policy=HTTP).parsebytes(b'Content-Type: '+ct.encode()+b'\r\n\r\n'+body)
            parts={}; fname=None; data=b''
            for part in msg.iter_parts():
                name=part.get_param('name', header='content-disposition')
                if name=='file': fname=part.get_filename(); data=part.get_payload(decode=True)
                else: parts[name]=part.get_payload(decode=True).decode()
            rec={"root":parts.get('root'),"print":parts.get('print'),"filename":fname,"bytes":len(data),"head":data[:12].decode()}
            class F: filename=fname
            f=F()
            open(sys.argv[1] if len(sys.argv)>1 else os.devnull,'a').write(json.dumps(rec)+"\n")
            self.send_json({"item":{"path":f.filename,"root":"gcodes"},"print_started":rec["print"]=="true","action":"create_file"},201)
        else: self.send_json({"error":{"code":404}},404)
import threading
for port in (7125,7126,7127,7128,7129):
    srv=http.server.ThreadingHTTPServer(('127.0.0.1',port),H)
    threading.Thread(target=srv.serve_forever,daemon=True).start()
threading.Event().wait()
