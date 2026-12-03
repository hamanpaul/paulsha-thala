#!/usr/bin/env python3
"""Regressions against original argv and raw fake-Docker inspect documents."""
from __future__ import annotations
import importlib.util
import json
import os
from pathlib import Path
import tempfile
import unittest

HERE = Path(__file__).resolve().parent
SPEC = importlib.util.spec_from_file_location("m5_t0_runtime", HERE / "m5_t0_runtime.py")
runtime_mod = importlib.util.module_from_spec(SPEC)
assert SPEC.loader is not None
SPEC.loader.exec_module(runtime_mod)
IMAGE_ID = "sha256:" + "a" * 64
SOURCE_TREE = "b" * 40
FAKE_DOCKER = r'''#!/usr/bin/env python3
import json, sys
from pathlib import Path
a=sys.argv[1:]; calls=Path("@CALLS@"); state_path=Path("@STATE@"); control_path=Path("@CONTROL@")
with calls.open("a") as f: f.write(json.dumps(a)+"\n")
state=json.loads(state_path.read_text()) if state_path.exists() else {"volumes":{},"containers":{}}
state.setdefault("deferred_volumes",{}); state.setdefault("deferred_containers",{})
c=json.loads(control_path.read_text()) if control_path.exists() else {}
def save(): state_path.write_text(json.dumps(state))
def out(v): print(json.dumps(v))
def missing(kind): print("Error: No such "+kind,file=sys.stderr); raise SystemExit(1)
if a[:2]==["image","inspect"]:
 out([{"Id":c.get("image_id","@IMAGE_ID@"),"Config":{"Labels":{"thala.flavor":c.get("image_flavor","ci-test"),"org.opencontainers.image.revision":c.get("source_tree","@SOURCE_TREE@")}}}])
elif a[:2]==["volume","inspect"]:
 n=a[-1]; v=state["volumes"].get(n)
 if v is None and n in state["deferred_volumes"]:
  seen=state.setdefault("deferred_volume_inspect_seen",{}); count=seen.get(n,0); seen[n]=count+1
  if count>=1: state["volumes"][n]=state["deferred_volumes"].pop(n); save(); v=state["volumes"][n]
  else: save(); missing("volume")
 if v is None: missing("volume")
 if c.get("fail_first_volume_inspect")==n:
  seen=state.setdefault("volume_inspect_seen",{}); count=seen.get(n,0); seen[n]=count+1; save()
  if count==0: print("temporary inspect failure",file=sys.stderr); raise SystemExit(1)
 labels=dict(v["labels"])
 if c.get("bad_volume_owner")==n: labels["thala.m5-t0.owner"]="foreign"
 out([{"Name":n,"Mountpoint":"/fake-volumes/"+n,"Labels":labels}])
elif a[:2]==["volume","create"]:
 n=a[-1]
 if n in state["volumes"]: print(n)
 else:
  labels={}; i=2
  while i<len(a) and a[i]=="--label":
   k,v=a[i+1].split("=",1); labels[k]=v; i+=2
  if c.get("foreign_volume_on_create")==n: labels["thala.m5-t0.owner"]="foreign"
  if c.get("delay_volume_until_second_inspect")==n: state["deferred_volumes"][n]={"labels":labels}
  else: state["volumes"][n]={"labels":labels}
  save(); print(n)
  if c.get("volume_create_then_fail")==n: print("simulated volume create response loss",file=sys.stderr); raise SystemExit(1)
elif a[:2]==["volume","rm"]: state["volumes"].pop(a[-1],None); save()
elif a[:2]==["inspect","--format"]:
 item=next((v for v in state["containers"].values() if v["Id"]==a[-1]),None)
 if a[-1] not in state["containers"] and item is None: missing("container")
 print("true" if (item or state["containers"].get(a[-1])).get("Running",False) else "false")
elif a[:1]==["inspect"]:
 n=a[-1]
 r=state["containers"].get(n) or next((v for v in state["containers"].values() if v["Id"]==n),None)
 if r is None and n in state["deferred_containers"]:
  seen=state.setdefault("deferred_container_inspect_seen",{}); count=seen.get(n,0); seen[n]=count+1
  if count>=1: state["containers"][n]=state["deferred_containers"].pop(n); save(); r=state["containers"][n]
  else: save(); missing("container")
 if r is None: missing("container")
 if c.get("fail_first_container_inspect")==n:
  seen=state.setdefault("container_inspect_seen",{}); count=seen.get(n,0); seen[n]=count+1; save()
  if count==0: print("temporary inspect failure",file=sys.stderr); raise SystemExit(1)
 r=json.loads(json.dumps(r))
 if c.get("bad_container_owner"): r["Config"]["Labels"]["thala.m5-t0.owner"]="foreign"
 if c.get("bad_container_id"): r["Id"]="foreign-id"
 if c.get("bad_container_image"): r["Image"]="sha256:"+"c"*64
 if c.get("bad_container_label"): r["Config"]["Labels"]["thala.flavor"]="prod"
 if c.get("drop_mount"): r["Mounts"].pop()
 if c.get("wrong_mount_source"):
  for m in r["Mounts"]:
   if m.get("Destination")=="/etc/thala": m["Source"]="/foreign/config"
 if c.get("wrong_volume_source"):
  for m in r["Mounts"]:
   if m.get("Type")=="volume": m["Source"]="/foreign/volume"
 if c.get("writable_bind"):
  for m in r["Mounts"]:
   if m.get("Destination")=="/etc/thala": m["RW"]=True
 out([r])
elif a[:1]==["create"]:
 n=a[a.index("--name")+1]
 if n in state["containers"]: print("container name already in use",file=sys.stderr); raise SystemExit(1)
 labels={}; mounts=[]; i=0
 while i<len(a):
  if a[i]=="--label": k,v=a[i+1].split("=",1); labels[k]=v; i+=2; continue
  if a[i]=="--mount":
   p=dict(x.split("=",1) for x in a[i+1].split(",") if "=" in x); mounts.append({"Type":p["type"],"Name":p.get("src") if p["type"]=="volume" else None,"Source":p.get("src") if p["type"]=="bind" else "/fake-volumes/"+p.get("src",""),"Destination":p["dst"],"RW":"readonly" not in a[i+1]}); i+=2; continue
  i+=1
 image=a[a.index("--entrypoint")+2] if "--entrypoint" in a else a[-1]
 item={"Id":"container-id-"+n,"Name":"/"+n,"Image":image,"Config":{"Image":image,"Labels":labels},"HostConfig":{"NetworkMode":a[a.index("--network")+1]},"Mounts":mounts,"Running":False}
 deferred_key="delay_runtime_until_second_inspect" if n.endswith("-runtime") else "delay_helper_until_second_inspect"
 if c.get(deferred_key)==n: state["deferred_containers"][n]=item
 else: state["containers"][n]=item
 save()
 if c.get("create_then_fail")==n: print("simulated create response loss",file=sys.stderr); raise SystemExit(1)
 print(item["Id"])
elif a[:1]==["start"]:
 target=a[-1]; item=next((v for v in state["containers"].values() if v["Id"]==target),None)
 if item is None: missing("container")
 name=item["Name"].lstrip("/")
 if c.get("fail_start")==name or ("snapshot" in name and c.get("fail_snapshot_start")==name.rsplit("-",1)[-1]):
  print("simulated start failure",file=sys.stderr); raise SystemExit(125)
 item["Running"]=True; save()
 if "snapshot" in name and "--attach" in a: print("snapshot bytes")
elif a[:1]==["stop"]:
 target=a[-1]; item=next((v for v in state["containers"].values() if v["Id"]==target),None)
 if item is None: missing("container")
 if c.get("fail_stop"): print("simulated stop failure",file=sys.stderr); raise SystemExit(1)
 if not c.get("stop_ignored"): item["Running"]=False
 save(); print(target)
elif a[:2]==["inspect","--format"] and a[2]=="{{.State.Running}}":
 target=a[-1]; item=next((v for v in state["containers"].values() if v["Id"]==target),None)
 if item is None: missing("container")
 print("true" if item.get("Running") else "false")
elif a[:1]==["logs"]:
 if c.get("fail_logs"): print("simulated logs failure",file=sys.stderr); raise SystemExit(1)
 print("fake runtime log")
elif a[:1]==["cp"]:
 if c.get("fail_cp"): print("simulated cp failure",file=sys.stderr); raise SystemExit(1)
 print("copied")
elif a[:1]==["exec"]:
 if c.get("health_fail"): print("health unavailable",file=sys.stderr); raise SystemExit(1)
 if "--env" not in a or "THALA_CONFIG=/opt/thala/daemon.default.json" not in a: print("missing config",file=sys.stderr); raise SystemExit(2)
 print("healthy")
elif a[:2]==["rm","-f"]:
 target=a[-1]
 for n,v in list(state["containers"].items()):
  if v["Id"]==target: del state["containers"][n]
 save()
else: print("unsupported fake docker request: "+repr(a),file=sys.stderr); raise SystemExit(2)
'''

class RuntimeIsolationRegressions(unittest.TestCase):
    def setUp(self):
        self.temp=tempfile.TemporaryDirectory(); self.root=Path(self.temp.name)
        self.home=self.root/"user-home"; self.home.mkdir(); self.calls=self.root/"calls.jsonl"
        self.state=self.root/"state.json"; self.control=self.root/"control.json"; self.fake=self.root/"docker"
        self.fake.write_text(FAKE_DOCKER.replace("@CALLS@",str(self.calls)).replace("@STATE@",str(self.state)).replace("@CONTROL@",str(self.control)).replace("@IMAGE_ID@",IMAGE_ID).replace("@SOURCE_TREE@",SOURCE_TREE))
        self.fake.chmod(0o700); self.env={"PATH":os.environ.get("PATH","")}
    def tearDown(self): self.temp.cleanup()
    def runtime(self,run_id="regression-01",**kwargs):
        kwargs.setdefault("temp_root",self.root/"tmp")
        return runtime_mod.Runtime(run_id,docker=str(self.fake),user_home=self.home,env=self.env,ready_timeout_s=1,**kwargs)
    def set_control(self,**data): self.control.write_text(json.dumps(data))
    def calls_json(self): return [json.loads(x) for x in self.calls.read_text().splitlines()] if self.calls.exists() else []
    def reset_case(self): self.tearDown(); self.setUp()

    def test_fake_judgment_transport_is_copied_without_fourth_bind(self):
        rt = self.runtime()
        rt.create()
        transport = rt.host_root / "fake-curl"
        transport.write_text("#!/bin/sh\nexit 0\n")
        transport.chmod(0o555)
        rt.recreate_runtime(fake_judgment_curl=transport,
                            extra_env=(("THALA_PI_BIN", "/claim/m5-t0/bin/pi"),))
        record = rt.inspect()
        binds = [m for m in record["Mounts"] if m["Type"] == "bind"]
        self.assertEqual(len(binds), 3)
        self.assertFalse(any(m["Destination"] == "/usr/local/bin/curl" for m in binds))
        calls = self.calls_json()
        copied = ["cp", str(transport), f"{rt.name}:/claim/m5-t0/bin/curl"]
        self.assertIn(copied, calls)
        self.assertLess(calls.index(copied), max(i for i, call in enumerate(calls) if call[0] == "start"))
        state = json.loads(self.state.read_text())
        state["containers"][rt.name]["Mounts"].append(
            {"Type": "bind", "Source": str(transport), "Destination": "/usr/local/bin/curl", "RW": False})
        self.state.write_text(json.dumps(state))
        with self.assertRaises(runtime_mod.IsolationError):
            rt.inspect()
        self.assertEqual(rt.cleanup(), [])

    def test_fake_judgment_transport_rejects_external_path_before_runtime_removal(self):
        rt = self.runtime()
        rt.create()
        external = self.root / "external-curl"
        external.write_text("#!/bin/sh\nexit 0\n")
        external.chmod(0o555)
        with self.assertRaises(runtime_mod.IsolationError):
            rt.recreate_runtime(fake_judgment_curl=external)
        self.assertIn(rt.name, rt.registered_containers)
        link = rt.host_root / "curl-link"
        link.symlink_to(external)
        with self.assertRaises(runtime_mod.IsolationError):
            rt.recreate_runtime(fake_judgment_curl=link)
        self.assertEqual(rt.cleanup(), [])

    def test_skills_and_creds_wrong_source_writable_or_missing_are_rejected(self):
        rt = self.runtime()
        rt.create()
        original = json.loads(self.state.read_text())
        for destination in ("/skills", "/run/thala-cred-src"):
            for mutation in ("source", "writable", "missing"):
                state = json.loads(json.dumps(original))
                mounts = state["containers"][rt.name]["Mounts"]
                mount = next(m for m in mounts if m["Destination"] == destination)
                if mutation == "source":
                    mount["Source"] = str(rt.run_root / "foreign")
                elif mutation == "writable":
                    mount["RW"] = True
                else:
                    mounts.remove(mount)
                self.state.write_text(json.dumps(state))
                with self.subTest(destination=destination, mutation=mutation):
                    with self.assertRaises(runtime_mod.IsolationError):
                        rt.inspect()
        self.state.write_text(json.dumps(original))
        self.assertEqual(rt.cleanup(), [])

    def test_fake_curl_copy_failure_preserves_failure_and_cleans_resources(self):
        rt = self.runtime()
        rt.create()
        transport = rt.host_root / "fake-curl"
        transport.write_text("#!/bin/sh\nexit 0\n")
        transport.chmod(0o555)
        self.set_control(fail_cp=True)
        with self.assertRaisesRegex(RuntimeError, "fake curl"):
            rt.recreate_runtime(fake_judgment_curl=transport)
        self.assertFalse(rt.registered_containers)
        self.assertFalse(rt.registered_volumes)
        self.assertEqual(rt.cleanup(), [])

    def test_real_argv_and_raw_inspect_include_all_mounts_and_config(self):
        rt=self.runtime(); rt.create(); calls=self.calls_json()
        run=next(x for x in calls if x[:1]==["create"] and "--name" in x and x[x.index("--name")+1]==rt.name)
        mounts=[run[i+1] for i,v in enumerate(run[:-1]) if v=="--mount"]
        self.assertEqual(len(mounts),7)
        self.assertIn(f"type=bind,src={rt.skills_dir},dst=/skills,readonly",mounts)
        self.assertIn(f"type=bind,src={rt.creds_dir},dst=/run/thala-cred-src,readonly",mounts)
        self.assertIn(f"type=bind,src={rt.config_dir},dst=/etc/thala,readonly",mounts)
        self.assertIn("--env",run); self.assertIn("THALA_CONFIG=/opt/thala/daemon.default.json",run)
        self.assertEqual(run[-1],IMAGE_ID); self.assertEqual(rt.inspect()["Image"],IMAGE_ID)
        self.assertTrue(any(x[:1]==["start"] and x[-1]=="container-id-"+rt.name for x in calls))
        health=next(x for x in calls if x[:1]==["exec"])
        self.assertIn("THALA_CONFIG=/opt/thala/daemon.default.json",health)
        self.assertEqual(rt.cleanup(),[])
        self.assertEqual(sum(x[:2]==["volume","rm"] for x in self.calls_json()),4)
        self.assertFalse(any("prune" in x for x in self.calls_json()))

    def test_raw_inspect_rejects_mount_source_mode_label_image_id_and_owner(self):
        for control in ({"drop_mount":True},{"wrong_mount_source":True},{"wrong_volume_source":True},{"writable_bind":True},{"bad_container_label":True},{"bad_container_image":True},{"bad_container_id":True},{"bad_container_owner":True}):
            with self.subTest(control=control):
                self.reset_case(); self.set_control(**control); rt=self.runtime()
                with self.assertRaises((runtime_mod.IsolationError,RuntimeError)): rt.create()
                if control.get("bad_container_id") or control.get("bad_container_owner"):
                    self.assertFalse(any(x[:2]==["rm","-f"] for x in self.calls_json()))
                else:
                    self.assertTrue(any(x[:2]==["rm","-f"] for x in self.calls_json()))

    def test_preexisting_container_or_volume_never_enters_cleanup(self):
        rt=self.runtime(); self.state.write_text(json.dumps({"volumes":{rt.volumes["state"]:{"labels":{}}},"containers":{}}))
        with self.assertRaisesRegex(runtime_mod.IsolationError,"沿用既有 volume"): rt.create()
        self.assertFalse(any(x[:2] in (["volume","rm"],["rm","-f"]) for x in self.calls_json()))
        self.reset_case(); rt=self.runtime(); self.state.write_text(json.dumps({"volumes":{},"containers":{rt.name:{"Id":"foreign-id","Name":"/"+rt.name}}}))
        with self.assertRaisesRegex(runtime_mod.IsolationError,"沿用既有 container"): rt.create()
        self.assertFalse(any(x[:2] in (["volume","rm"],["rm","-f"]) for x in self.calls_json()))

    def test_formal_names_and_unregistered_resources_refused_before_docker(self):
        rt=self.runtime()
        for name in ("thala-runtime",rt.name+"-unregistered"):
            with self.subTest(name=name),self.assertRaises(runtime_mod.IsolationError): rt.remove_container(name)
        for name in sorted(runtime_mod.FORMAL_VOLUMES|{rt.name+"-unregistered"}):
            with self.subTest(name=name),self.assertRaises(runtime_mod.IsolationError): rt.remove_volume(name)
        self.assertEqual(self.calls_json(),[])

    def test_formal_host_roots_refused(self):
        rt=self.runtime()
        for path in (self.home/"thala-host",self.home/".thala-cred-src"):
            with self.assertRaises(runtime_mod.IsolationError): rt._check_host_root(path)
        for root in (self.home/"thala-host",self.home):
            nested=self.runtime("nested-"+root.name,temp_root=root)
            with self.assertRaises(runtime_mod.IsolationError): nested._check_host_root(nested.host_root)
        self.assertEqual(self.calls_json(),[])

    def test_image_id_flavor_source_tree_are_checked_before_volume_creation(self):
        for control,expected in (({"image_id":"wrong"},None),({"image_flavor":"prod"},None),({"source_tree":"unknown"},None),({},"c"*40)):
            with self.subTest(control=control,expected=expected):
                self.reset_case(); self.set_control(**control); rt=self.runtime(expected_source_tree=expected)
                with self.assertRaises(runtime_mod.IsolationError): rt.create()
                self.assertFalse(any(x[:2]==["volume","create"] for x in self.calls_json()))

    def test_health_failure_preserves_logs_inputs_and_volume_snapshots_before_cleanup(self):
        self.set_control(health_fail=True); rt=self.runtime()
        with self.assertRaisesRegex(TimeoutError,"逾時"): rt.create()
        evidence=rt.run_root/"failure-evidence"
        for name in ("runtime.log","runtime-inspect.json","run.json","host-root/config"):
            self.assertTrue((evidence/name).exists(),name)
        for kind in runtime_mod.VOLUME_KINDS:
            self.assertTrue((evidence/f"{kind}.tar").is_file(), self.calls_json())
            self.assertEqual((evidence/f"{kind}.tar").read_bytes(),b"snapshot bytes\n")
        self.assertEqual(rt.registered_containers,{}); self.assertEqual(rt.registered_volumes,{})
        self.assertEqual(sum(x[:2]==["volume","rm"] for x in self.calls_json()),4)

    def test_runtime_is_stopped_before_volume_snapshots(self):
        self.set_control(health_fail=True); rt=self.runtime()
        with self.assertRaisesRegex(TimeoutError,"逾時"): rt.create()
        calls=self.calls_json()
        stop_at=next(i for i,x in enumerate(calls) if x[:1]==["stop"])
        snap_at=next(i for i,x in enumerate(calls) if x[:1]==["create"] and any("snapshot" in str(v) for v in x))
        self.assertLess(stop_at,snap_at,calls)
        self.assertEqual(sum(x[:2]==["volume","rm"] for x in calls),4)

    def test_snapshot_without_confirmed_stop_retains_volumes_and_reports(self):
        for control in ({"fail_stop":True},{"stop_ignored":True}):
            with self.subTest(control=control):
                self.reset_case(); self.set_control(health_fail=True,**control); rt=self.runtime()
                with self.assertRaisesRegex(RuntimeError,"一致 snapshot 失敗"): rt.create()
                calls=self.calls_json()
                self.assertFalse(any(x[:2]==["volume","rm"] for x in calls),calls)
                self.assertEqual(len(rt.registered_volumes),4)

    def test_unowned_volume_created_after_absence_check_is_never_registered_or_snapshotted(self):
        rt=self.runtime(); self.set_control(foreign_volume_on_create=rt.volumes["state"])
        with self.assertRaisesRegex(RuntimeError,"volume 清理未完成") as raised:
            rt.create()
        calls=self.calls_json()
        self.assertIn("所有權驗證失敗",str(raised.exception))
        self.assertNotIn(rt.volumes["state"],rt.registered_volumes)
        self.assertIn(("volume",rt.volumes["state"]),rt.unresolved_creates)
        self.assertFalse(any(x[:1]==["create"] and "--name" in x and "snapshot" in x[x.index("--name")+1] for x in calls))
        self.assertFalse(any(x[:2]==["volume","rm"] and x[-1]==rt.volumes["state"] for x in calls))

    def test_runtime_created_then_start_failure_is_owned_tracked_and_cleaned(self):
        rt=self.runtime(); self.set_control(fail_start=rt.name)
        with self.assertRaisesRegex(RuntimeError,"啟動 T0 runtime失敗"):
            rt.create()
        calls=self.calls_json()
        self.assertTrue(any(x[:1]==["create"] and "--name" in x and x[x.index("--name")+1]==rt.name for x in calls))
        self.assertTrue(any(x[:2]==["rm","-f"] and x[-1]=="container-id-"+rt.name for x in calls))
        self.assertEqual(sum(x[:2]==["volume","rm"] for x in calls),4)

    def test_runtime_create_error_after_daemon_creation_recovers_by_name_and_cleans(self):
        rt=self.runtime(); self.set_control(create_then_fail=rt.name)
        with self.assertRaisesRegex(RuntimeError,"建立 T0 runtime失敗"):
            rt.create()
        calls=self.calls_json()
        self.assertTrue(any(x[:1]==["inspect"] and x[-1]==rt.name for x in calls))
        self.assertTrue(any(x[:2]==["rm","-f"] and x[-1]=="container-id-"+rt.name for x in calls))
        self.assertEqual(sum(x[:2]==["volume","rm"] for x in calls),4)

    def test_volume_create_error_after_daemon_creation_recovers_raw_inspect_and_cleans(self):
        rt=self.runtime(); name=rt.volumes["state"]; self.set_control(volume_create_then_fail=name)
        with self.assertRaisesRegex(RuntimeError,"建立 state volume失敗"):
            rt.create()
        calls=self.calls_json()
        create=next(x for x in calls if x[:2]==["volume","create"] and x[-1]==name)
        self.assertIn(f"thala.m5-t0.run={rt.run_id}",create)
        self.assertIn(f"thala.m5-t0.owner={rt.owner_token}",create)
        self.assertTrue(any(x[:2]==["volume","inspect"] and x[-1]==name for x in calls))
        self.assertTrue(any(x[:2]==["volume","rm"] and x[-1]==name for x in calls))
        self.assertEqual(rt.unresolved_creates,{})

    def test_volume_create_timeout_after_daemon_creation_recovers_and_cleans(self):
        rt=self.runtime(); name=rt.volumes["state"]
        original=rt._docker
        def lose_create_response(*args,**kwargs):
            result=original(*args,**kwargs)
            if args[:2]==("volume","create") and args[-1]==name:
                raise runtime_mod.subprocess.TimeoutExpired([rt.docker,*args],timeout=0.01)
            return result
        rt._docker=lose_create_response
        with self.assertRaises(runtime_mod.subprocess.TimeoutExpired):
            rt.create()
        calls=self.calls_json()
        self.assertTrue(any(x[:2]==["volume","create"] and x[-1]==name for x in calls))
        self.assertTrue(any(x[:2]==["volume","inspect"] and x[-1]==name for x in calls))
        self.assertTrue(any(x[:2]==["volume","rm"] and x[-1]==name for x in calls))
        self.assertEqual(rt.unresolved_creates,{})

    def test_first_volume_owner_inspect_failure_recovers_and_continues(self):
        rt=self.runtime(); name=rt.volumes["state"]; self.set_control(fail_first_volume_inspect=name)
        rt.create()
        calls=self.calls_json()
        inspects=[x for x in calls if x[:2]==["volume","inspect"] and x[-1]==name]
        self.assertEqual(len(inspects),3)
        self.assertEqual(rt.registered_volumes[name],rt.owner_token)
        self.assertEqual(rt.unresolved_creates,{})
        self.assertEqual(rt.cleanup(),[])

    def test_uncertain_create_recovery_is_parameterized_for_volume_runtime_and_snapshot_helper(self):
        """Each Docker resource kind recovers errors, timeouts, and first-inspect failures."""
        for kind in ("volume", "runtime", "snapshot-helper"):
            for uncertain in ("response-error", "timeout", "first-inspect"):
                with self.subTest(kind=kind, uncertain=uncertain):
                    self.reset_case()
                    rt=self.runtime()
                    if kind == "volume":
                        name=rt.volumes["state"]
                        key={"response-error":"volume_create_then_fail",
                             "first-inspect":"fail_first_volume_inspect"}.get(uncertain)
                        if key: self.set_control(**{key:name})
                        if uncertain == "timeout":
                            original=rt._docker
                            def lose_volume_response(*args,**kwargs):
                                result=original(*args,**kwargs)
                                if args[:2]==("volume","create") and args[-1]==name:
                                    raise runtime_mod.subprocess.TimeoutExpired([rt.docker,*args],timeout=0.01)
                                return result
                            rt._docker=lose_volume_response
                        if uncertain == "first-inspect":
                            rt.create()
                        else:
                            with self.assertRaises((RuntimeError,runtime_mod.subprocess.TimeoutExpired)):
                                rt.create()
                        calls=self.calls_json()
                        self.assertTrue(any(x[:2]==["volume","inspect"] and x[-1]==name for x in calls))
                        self.assertNotIn(("volume",name),rt.unresolved_creates)
                        self.assertEqual(rt.cleanup(preserve_volumes=False),[])
                    else:
                        name=rt.name if kind == "runtime" else f"thala-m5-t0-{rt.run_id}-snapshot-state"
                        config={}
                        if uncertain == "response-error": config["create_then_fail"]=name
                        if uncertain == "first-inspect": config["fail_first_container_inspect"]=name
                        if kind == "snapshot-helper": config["health_fail"]=True
                        if config: self.set_control(**config)
                        if uncertain == "timeout":
                            if kind == "snapshot-helper": self.set_control(health_fail=True)
                            original=rt._docker
                            def lose_container_response(*args,**kwargs):
                                result=original(*args,**kwargs)
                                if args[:1]==("create",) and "--name" in args and args[args.index("--name")+1]==name:
                                    raise runtime_mod.subprocess.TimeoutExpired([rt.docker,*args],timeout=0.01)
                                return result
                            rt._docker=lose_container_response
                        if kind == "runtime" and uncertain == "first-inspect":
                            rt.create()
                        elif kind == "runtime":
                            with self.assertRaises((RuntimeError,runtime_mod.subprocess.TimeoutExpired)):
                                rt.create()
                        else:
                            with self.assertRaises((RuntimeError,TimeoutError)):
                                rt.create()
                        calls=self.calls_json()
                        self.assertTrue(any(x[:1]==["inspect"] and x[-1]==name for x in calls))
                        self.assertNotIn(("container",name),rt.unresolved_creates)
                        self.assertEqual(rt.cleanup(preserve_volumes=False),[])
                        state=json.loads(self.state.read_text())
                        self.assertEqual(state["containers"],{})
                        self.assertEqual(state["volumes"],{})

    def test_cleanup_rechecks_attempted_names_after_first_inspect_reports_absent(self):
        """A daemon may create an owned resource after its first name inspect."""
        for kind in ("volume", "runtime", "snapshot-helper"):
            with self.subTest(kind=kind):
                self.reset_case()
                rt=self.runtime()
                if kind == "volume":
                    name=rt.volumes["state"]
                    self.set_control(delay_volume_until_second_inspect=name)
                    with self.assertRaisesRegex(runtime_mod.IsolationError,"volume create 後不存在"):
                        rt.create()
                elif kind == "runtime":
                    name=rt.name
                    self.set_control(delay_runtime_until_second_inspect=name)
                    with self.assertRaisesRegex(RuntimeError,"找不到待登記的 container"):
                        rt.create()
                else:
                    rt.create()
                    name=f"thala-m5-t0-{rt.run_id}-snapshot-state"
                    self.set_control(delay_helper_until_second_inspect=name)
                    evidence=rt.run_root/"manual-evidence"
                    evidence.mkdir()
                    errors=rt._snapshot_volume(rt.volumes["state"],"state",evidence)
                    self.assertTrue(any("volume snapshot state 失敗" in item for item in errors))
                    self.assertEqual(rt.cleanup(),[])
                calls=self.calls_json()
                if kind == "volume":
                    inspections=[x for x in calls if x[:2]==["volume","inspect"] and x[-1]==name]
                else:
                    inspections=[x for x in calls if x[:1]==["inspect"] and x[-1]==name]
                self.assertGreaterEqual(len(inspections),2)
                state=json.loads(self.state.read_text())
                if kind == "volume":
                    self.assertEqual((rt.run_root/"failure-evidence"/"state.tar").read_bytes(),b"snapshot bytes\n")
                self.assertNotIn(name,state["volumes"])
                self.assertNotIn(name,state["containers"])
                self.assertNotIn(name,state["deferred_volumes"])
                self.assertNotIn(name,state["deferred_containers"])
                self.assertNotIn(("volume" if kind=="volume" else "container",name),rt.attempted_creates)

    def test_recreate_runtime_uses_pending_create_and_recovers_lost_create_response(self):
        rt=self.runtime(); rt.create(); rt.remove_container(rt.name)
        original=rt._docker
        lost=[False]
        def lose_recreate_response(*args,**kwargs):
            result=original(*args,**kwargs)
            if args[:1]==("create",) and "--name" in args and args[args.index("--name")+1]==rt.name and not lost[0]:
                lost[0]=True
                raise runtime_mod.subprocess.TimeoutExpired([rt.docker,*args],timeout=0.01)
            return result
        rt._docker=lose_recreate_response
        with self.assertRaises(runtime_mod.subprocess.TimeoutExpired):
            rt.recreate_runtime(extra_env=(("THALA_CONFIG","/etc/thala/daemon.json"),
                                           ("THALA_CLAUDE_BIN","/claim/m5-t0/bin/claude")))
        calls=self.calls_json()
        create=[x for x in calls if x[:1]==["create"] and "--name" in x
                and x[x.index("--name")+1]==rt.name][-1]
        self.assertIn(f"{runtime_mod.RUN_LABEL}={rt.run_id}",create)
        self.assertIn(f"{runtime_mod.OWNER_LABEL}={rt.owner_token}",create)
        self.assertIn("THALA_CONFIG=/etc/thala/daemon.json",create)
        self.assertIn("THALA_CLAUDE_BIN=/claim/m5-t0/bin/claude",create)
        self.assertTrue(any(x[:1]==["inspect"] and x[-1]==rt.name for x in calls))
        self.assertNotIn(("container",rt.name),rt.pending_creates)
        self.assertNotIn(("container",rt.name),rt.unresolved_creates)
        state=json.loads(self.state.read_text())
        self.assertEqual(state["containers"],{})
        self.assertEqual(state["volumes"],{})
        self.assertTrue(any(x[:1]==["stop"] for x in calls))
        self.assertEqual(sum(x[:2]==["volume","rm"] for x in calls),4)

    def test_failure_evidence_checks_each_snapshot_and_reports_retained_volumes(self):
        rt=self.runtime(); self.set_control(health_fail=True,fail_snapshot_start="state",fail_logs=True)
        with self.assertRaises(RuntimeError) as raised:
            rt.create()
        self.assertIn("保存 runtime.log 失敗",str(raised.exception))
        self.assertIn("volume snapshot state 失敗",str(raised.exception))
        calls=self.calls_json()
        attempted=[x[x.index("--name")+1] for x in calls if x[:1]==["create"] and "--name" in x and "snapshot" in x[x.index("--name")+1]]
        self.assertEqual(len(attempted),4)
        self.assertLess(next(i for i,x in enumerate(calls) if x[:1]==["stop"]),
                        next(i for i,x in enumerate(calls) if x[:1]==["create"] and "snapshot" in x[x.index("--name")+1]))
        self.assertEqual(sum(x[:2]==["volume","rm"] for x in calls),0)
        for argv in [x for x in calls if x[:1]==["create"] and "--name" in x and "snapshot" in x[x.index("--name")+1]]:
            helper=argv[argv.index("--name")+1]
            self.assertTrue(any(x[:2]==["rm","-f"] and x[-1]=="container-id-"+helper for x in calls))
        failures=rt.cleanup()
        self.assertEqual(set(failures), {
            f"volume 因失敗現場保存失敗而保留：{name}"
            for name in rt.volumes.values()
        })
        state=json.loads(self.state.read_text())
        self.assertEqual(set(state["volumes"]),set(rt.volumes.values()))
        self.assertEqual(sum(x[:2]==["volume","rm"] for x in self.calls_json()),0)

    def test_runtime_stop_failure_prevents_snapshots_and_preserves_volumes(self):
        rt=self.runtime(); self.set_control(health_fail=True,fail_stop=True)
        with self.assertRaisesRegex(RuntimeError,"停止 runtime"):
            rt.create()
        calls=self.calls_json()
        self.assertTrue(any(x[:1]==["stop"] for x in calls))
        self.assertFalse(any(x[:1]==["create"] and "snapshot" in x[x.index("--name")+1]
                             for x in calls if "--name" in x))
        self.assertEqual(sum(x[:2]==["volume","rm"] for x in calls),0)
        self.assertTrue(rt.preserve_volumes_on_cleanup)

    def test_snapshot_helper_uses_run_name_labels_registration_and_individual_cleanup(self):
        rt=self.runtime(); self.set_control(health_fail=True)
        with self.assertRaises(TimeoutError): rt.create()
        calls=self.calls_json()
        helpers=[x for x in calls if x[:1]==["create"] and "--name" in x and "snapshot" in x[x.index("--name")+1]]
        self.assertEqual(len(helpers),4)
        for argv in helpers:
            name=argv[argv.index("--name")+1]
            self.assertTrue(name.startswith(f"thala-m5-t0-{rt.run_id}-"))
            self.assertIn(f"thala.m5-t0.run={rt.run_id}",argv)
            self.assertIn(f"thala.m5-t0.owner={rt.owner_token}",argv)
            self.assertIn(f"thala.m5-t0.resource={name}",argv)
            self.assertTrue(any(x[:2]==["rm","-f"] and x[-1]=="container-id-"+name for x in calls))

    def test_cleanup_refuses_after_container_ownership_changes(self):
        rt=self.runtime(); rt.create(); self.set_control(bad_container_owner=True)
        failures=rt.cleanup()
        self.assertTrue(any("容器清理失敗" in x for x in failures))
        self.assertFalse(any(x[:2]==["rm","-f"] for x in self.calls_json()))

if __name__=="__main__": unittest.main(verbosity=2)
