#!/usr/bin/env python3
"""Offline checks for scripts/ec2-test (AWS and SSH are stubbed)."""
import contextlib
import hashlib
import importlib.util
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import unittest
from unittest import mock

sys.dont_write_bytecode = True

SCRIPT = Path(__file__).with_name("ec2-test")
spec = importlib.util.spec_from_loader("ec2_test", loader=None)
ec2 = importlib.util.module_from_spec(spec)
ec2.__file__ = str(SCRIPT)
exec(compile(SCRIPT.read_bytes(), str(SCRIPT), "exec"), ec2.__dict__)


class PlatformTest(unittest.TestCase):
    def test_defaults_and_c6g(self):
        self.assertEqual(ec2.select_platform("", "")[:2], ("amd64", "t3.nano"))
        self.assertEqual(ec2.select_platform("arm64", "")[:2], ("arm64", "t4g.nano"))
        self.assertEqual(ec2.select_platform("arm64", "c6g.large")[:2], ("arm64", "c6g.large"))

    def test_architecture_mismatch(self):
        for arch, kind in (("amd64", "c6g.large"), ("arm64", "t3.nano"), ("arm64", "c6g.xlarge")):
            with self.subTest(arch=arch, kind=kind), self.assertRaises(ec2.WorkflowError):
                ec2.select_platform(arch, kind)

    def test_credit_specification_is_conditional(self):
        template = json.loads(ec2.TEMPLATE.read_text())
        condition = template["Conditions"]["BurstableInstance"]
        self.assertEqual(condition, {"Fn::Not": [{"Fn::Equals": [{"Ref": "InstanceType"}, "c6g.large"]}]})
        credits = template["Resources"]["TestHost"]["Properties"]["CreditSpecification"]
        self.assertEqual(credits, {"Fn::If": ["BurstableInstance", {"CPUCredits": "standard"}, {"Ref": "AWS::NoValue"}]})


SETTINGS = {"HYDRA_EC2_KEY_NAME": "key", "HYDRA_EC2_SSH_CIDR": "198.51.100.7/32"}
AMI = "ami-05120fb74a62b9654"


def tags(l4=True):
    values = dict(ec2.STACK_TAGS, **({"HydraProfile": "l4"} if l4 else {}))
    return [{"Key": key, "Value": value} for key, value in values.items()]


def stack(status="CREATE_COMPLETE", l4=True):
    outputs = {"InstanceId": "i-1", "InstanceType": "g6.2xlarge", "PublicIp": "203.0.113.5"}
    return {"StackId": "arn:stack/1", "StackStatus": status, "Tags": tags(l4),
            "Outputs": [{"OutputKey": key, "OutputValue": value} for key, value in outputs.items()]}


def instance(state="running", kind="g6.2xlarge", ident="i-1"):
    return {"InstanceId": ident, "InstanceType": kind, "State": {"Name": state},
            "PublicIpAddress": "203.0.113.5",
            "BlockDeviceMappings": [{"Ebs": {"VolumeId": "vol-1"}}]}


class FakeAWS:
    """Just enough CloudFormation and EC2 state for one stack."""

    def __init__(self, current=None, instances=()):
        self.stack = current
        self.instances = list(instances)
        self.volumes = {"vol-1": "in-use"} if current else {}
        self.groups = ["sg-1"] if current else []
        self.calls = []
        self.create_fails = False
        self.after_delete = {}

    def __call__(self, service, operation, *args, **kwargs):
        self.calls.append((operation, args))
        if operation == "describe-stacks":
            return {"Stacks": [self.stack]} if self.stack else None
        if operation == "describe-subnets":
            return {"Subnets": [{"SubnetId": "subnet-1", "VpcId": "vpc-1", "State": "available"}]}
        if operation == "create-stack":
            self.stack = stack("CREATE_IN_PROGRESS", l4='"l4"' in args[args.index("--tags") + 1])
            self.instances = [instance()]
            return {"StackId": "arn:stack/1"}
        if operation == "wait":
            if args[0] == "stack-create-complete":
                if self.create_fails:
                    self.stack["StackStatus"] = "ROLLBACK_COMPLETE"
                    self.instances = []
                    raise ec2.WorkflowError("Waiter StackCreateComplete failed")
                self.stack["StackStatus"] = "CREATE_COMPLETE"
            return {}
        if operation == "describe-stack-events":
            def event(name, reason):
                return {"LogicalResourceId": name, "ResourceStatus": "CREATE_FAILED", "ResourceStatusReason": reason}
            # Newest first, as CloudFormation returns them.
            return {"StackEvents": [event("Other", "Resource creation cancelled"),
                                    event("TestHost", "InsufficientInstanceCapacity")]}
        if operation == "describe-stack-resources":
            return {"StackResources": [
                {"LogicalResourceId": "TestHost", "PhysicalResourceId": "i-1"},
                {"LogicalResourceId": "TestHostSecurityGroup", "PhysicalResourceId": "sg-1"}]}
        if operation == "delete-stack":
            self.stack = None
            self.instances = [instance(self.after_delete.get("state", "terminated"))]
            self.volumes = self.after_delete.get("volumes", {})
            self.groups = []
            return {}
        if operation == "describe-instances":
            selector = args[-1]
            found = self.instances
            if "instance-id" in selector:
                found = [item for item in found if item["InstanceId"] == selector.split("=")[-1]]
            if "instance-type" in selector:
                found = [item for item in found if item["InstanceType"].startswith("g6")]
            return {"Reservations": [{"Instances": found}] if found else []}
        if operation == "describe-volumes":
            return {"Volumes": [{"VolumeId": k, "State": v} for k, v in self.volumes.items()]}
        if operation == "describe-security-groups":
            return {"SecurityGroups": [{"GroupId": item} for item in self.groups]}
        raise AssertionError(operation)

    def did(self, operation):
        return [args for name, args in self.calls if name == operation]


class Case(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.tmp = Path(temporary.name).resolve()
        clock = [0.0]
        fake_time = mock.Mock(monotonic=lambda: clock[0],
                              sleep=lambda seconds: clock.__setitem__(0, clock[0] + seconds))
        environment = {key: value for key, value in os.environ.items() if not key.startswith("HYDRA_EC2_")}
        environment["SSH_AUTH_SOCK"] = "stub"
        for patcher in (mock.patch.object(ec2, "time", fake_time),
                        mock.patch.object(ec2, "load_settings", lambda: dict(SETTINGS)),
                        mock.patch.dict(os.environ, environment, clear=True)):
            patcher.start()
            self.addCleanup(patcher.stop)

    def run_cli(self, aws, *argv):
        out, err = io.StringIO(), io.StringIO()
        with mock.patch.object(ec2.TestHost, "aws", lambda host, *a, **k: aws(*a, **k)), \
                mock.patch.object(sys, "argv", ["ec2-test", *argv]), \
                contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            try:
                code = ec2.main()
            except SystemExit as exit_:
                code = exit_.code
        return code, out.getvalue(), err.getvalue()


class LaunchTest(Case):
    def parameters(self, aws):
        (args,) = aws.did("create-stack")
        values = json.loads(args[args.index("--parameters") + 1])
        return {item["ParameterKey"]: item["ParameterValue"] for item in values}, args

    def test_default_profile_parameters_unchanged(self):
        aws = FakeAWS()
        code, _, err = self.run_cli(aws, "up")
        self.assertEqual(code, 0, err)
        values, args = self.parameters(aws)
        self.assertEqual(values, {
            "VpcId": "vpc-1", "SubnetId": "subnet-1", "KeyName": "key", "SshCidr": "198.51.100.7/32",
            "VeilidPeerCidr": "", "ServicePorts": "closed", "InstanceType": "t3.nano",
            "ImageId": ec2.AMI_PARAMETERS["amd64"]})
        self.assertEqual(args[args.index("--template-body") + 1], f"file://{ec2.TEMPLATE}")
        self.assertEqual(json.loads(args[args.index("--tags") + 1]), tags(l4=False))
        self.assertEqual(aws.did("describe-instances"), [])

    def test_l4_parameters_and_zone(self):
        aws = FakeAWS()
        code, out, err = self.run_cli(aws, "--profile", "l4", "up", "--zone", "us-west-2c")
        self.assertEqual(code, 0, err)
        values, args = self.parameters(aws)
        self.assertEqual(values, {"VpcId": "vpc-1", "SubnetId": "subnet-1", "KeyName": "key",
                                  "SshCidr": "198.51.100.7/32", "LifetimeMinutes": "180"})
        self.assertEqual(args[args.index("--template-body") + 1], f"file://{ec2.L4_TEMPLATE}")
        self.assertEqual(json.loads(args[args.index("--tags") + 1]), tags())
        self.assertIn("Name=availability-zone,Values=us-west-2c", aws.did("describe-subnets")[0])
        self.assertIn("InstanceState running", out)

    def test_l4_wrong_region(self):
        aws = FakeAWS()
        code, _, err = self.run_cli(aws, "--region", "us-east-1", "--profile", "l4", "up")
        self.assertEqual(code, 1)
        self.assertIn("pins an AMI that exists only in us-west-2", err)
        self.assertEqual(aws.did("create-stack"), [])

    def test_lifetime_bounds(self):
        for value, ok in (("29", False), ("30", True), ("360", True), ("361", False), ("0", False)):
            with self.subTest(value=value):
                aws = FakeAWS()
                code, _, err = self.run_cli(aws, "--profile", "l4", "up", "--lifetime-minutes", value)
                self.assertEqual(code == 0, ok, err)
                if ok:
                    self.assertEqual(self.parameters(aws)[0]["LifetimeMinutes"], value)
                else:
                    self.assertIn("--lifetime-minutes must be from 30 to 360", err)
        code, _, err = self.run_cli(FakeAWS(), "up", "--lifetime-minutes", "60")
        self.assertEqual(code, 2)
        self.assertIn("need --profile l4", err)

    def test_profile_mismatch(self):
        for action in (["status"], ["up"], ["down", "--discard"]):
            aws = FakeAWS(stack(l4=False), [instance(kind="t3.nano")])
            code, _, err = self.run_cli(aws, "--profile", "l4", *action)
            self.assertEqual(code, 1)
            self.assertIn("is not an l4 stack", err)
            self.assertEqual(aws.did("delete-stack"), [])
        for action in (["status"], ["up"], ["down"]):
            aws = FakeAWS(stack(), [instance()])
            code, _, err = self.run_cli(aws, *action)
            self.assertEqual(code, 1)
            self.assertIn("is an l4 stack. Use --profile l4", err)
            self.assertEqual(aws.did("delete-stack"), [])

    def test_existing_g6_shutting_down_refused(self):
        aws = FakeAWS(instances=[instance("shutting-down", ident="i-old"), instance("terminated", ident="i-gone")])
        code, _, err = self.run_cli(aws, "--profile", "l4", "up")
        self.assertEqual(code, 1)
        self.assertIn("i-old (shutting-down)", err)
        self.assertNotIn("i-gone", err)
        self.assertEqual(aws.did("create-stack"), [])

    def test_create_failure_reason_and_removal(self):
        aws = FakeAWS()
        aws.create_fails = True
        code, _, err = self.run_cli(aws, "--profile", "l4", "up")
        self.assertEqual(code, 1)
        self.assertIn("Create failed. TestHost: InsufficientInstanceCapacity", err)
        self.assertIn("Removed the stack", err)
        self.assertEqual(len(aws.did("delete-stack")), 1)
        self.assertIsNone(aws.stack)

    def test_l4_template_and_deadline(self):
        template = json.loads(ec2.L4_TEMPLATE.read_text())
        properties = template["Resources"]["TestHost"]["Properties"]
        self.assertEqual((properties["ImageId"], properties["InstanceType"]), (AMI, "g6.2xlarge"))
        self.assertEqual(properties["InstanceInitiatedShutdownBehavior"], "terminate")
        self.assertEqual(properties["MetadataOptions"]["HttpTokens"], "required")
        self.assertEqual(properties["BlockDeviceMappings"][0]["Ebs"], {
            "DeleteOnTermination": True, "Encrypted": True, "VolumeType": "gp3", "VolumeSize": 135})
        group = template["Resources"]["TestHostSecurityGroup"]["Properties"]
        self.assertEqual(group["SecurityGroupIngress"], [
            {"IpProtocol": "tcp", "FromPort": 22, "ToPort": 22, "CidrIp": {"Ref": "SshCidr"}}])
        self.assertEqual([r["Type"] for r in template["Resources"].values()],
                         ["AWS::EC2::SecurityGroup", "AWS::EC2::Instance"])

        lines = properties["UserData"]["Fn::Base64"]["Fn::Join"][1]
        script = "\n".join(line if isinstance(line, str) else line["Fn::Sub"] for line in lines)
        self.assertTrue(script.startswith("#cloud-boothook\n#!/bin/sh\n"))
        # Run it with stubbed tools and its two /etc paths moved into a temporary directory.
        units = self.tmp / "systemd"
        units.mkdir()
        script = script.replace("${LifetimeMinutes}", "45").replace("/etc/systemd/system", str(units))
        script = script.replace("/etc/hydra-deadline", str(self.tmp / "deadline"))
        stubs = ('date() { case "$*" in *minutes*) echo "$FAKE_END";; "+%s") echo 100;; *) echo "AT $3";; esac; }\n'
                 'systemctl() { echo "systemctl $*"; return $FAKE_STATUS; }\npoweroff() { echo "poweroff $*"; }\n')

        def boot(end, status="0"):
            return subprocess.run(["/bin/sh"], input=stubs + script, text=True, capture_output=True,
                                  env={"FAKE_END": end, "FAKE_STATUS": status, "PATH": os.environ["PATH"]},
                                  check=True).stdout

        first = boot("2800")
        self.assertIn("systemctl --no-block start hydra-deadline.timer", first)
        self.assertNotIn("poweroff", first)
        self.assertIn("OnCalendar=AT @2800", (units / "hydra-deadline.timer").read_text())
        self.assertIn("ExecStart=/usr/bin/systemctl --force poweroff", (units / "hydra-deadline.service").read_text())
        boot("9999")  # A reboot keeps the first deadline.
        self.assertIn("@2800", (units / "hydra-deadline.timer").read_text())
        self.assertIn("poweroff -f", boot("2800", status="1"))
        (self.tmp / "deadline").write_text("50\n")
        self.assertIn("poweroff -f", boot("2800"))


class DownTest(Case):
    def collected(self, instance_id="i-1"):
        directory = self.tmp / "collected"
        directory.mkdir(exist_ok=True)
        (directory / "result").write_bytes(b"data")
        (directory / ec2.MARKER).write_text(json.dumps({"instance_id": instance_id, "files": {
            "result": {"size": 4, "sha256": hashlib.sha256(b"data").hexdigest()}}}))
        return str(directory)

    def down(self, aws, *flags):
        return self.run_cli(aws, "--profile", "l4", "down", *flags)

    def refused(self, message, *flags):
        aws = FakeAWS(stack(), [instance()])
        code, _, err = self.down(aws, *flags)
        self.assertEqual(code, 1)
        self.assertIn(message, err)
        self.assertEqual(aws.did("delete-stack"), [])

    def test_refused_with_neither_or_both(self):
        self.refused("exactly one of --collected DIR or --discard")
        self.refused("exactly one of --collected DIR or --discard", "--discard", "--collected", self.collected())

    def test_refused_unmarked_directory(self):
        self.refused("has no valid collection.json", "--collected", str(self.tmp))

    def test_refused_tampered_directory(self):
        directory = self.collected()
        (Path(directory) / "result").write_bytes(b"DATA")
        self.refused("changed 'result'", "--collected", directory)

    def test_refused_other_instance(self):
        self.refused("was collected from i-other, not from this host i-1", "--collected", self.collected("i-other"))

    def test_success(self):
        aws = FakeAWS(stack(), [instance()])
        code, out, err = self.down(aws, "--collected", self.collected())
        self.assertEqual(code, 0, err)
        self.assertIn("security group sg-1, volumes vol-1", out)
        self.assertIn("Instance terminated; volumes and security group are gone.", out)

    def test_lingering_volume(self):
        aws = FakeAWS(stack(), [instance()])
        aws.after_delete = {"volumes": {"vol-1": "available"}}
        code, _, err = self.down(aws, "--discard")
        self.assertEqual(code, 1)
        self.assertIn("these remain: volume vol-1 (available).", err)
        code, _, err = self.down(aws, "--discard")
        self.assertEqual(code, 1)
        self.assertIn("stack is absent but these remain: volume vol-1", err)

    def test_stuck_shutting_down(self):
        aws = FakeAWS(stack(), [instance()])
        aws.after_delete = {"state": "shutting-down"}
        code, _, err = self.down(aws, "--discard")
        self.assertEqual(code, 1)
        self.assertIn("instance i-1 (shutting-down)", err)

    def test_self_terminated_instance(self):
        for instances in ([instance("terminated")], []):
            aws = FakeAWS(stack(), instances)
            aws.volumes = {}
            code, out, err = self.run_cli(aws, "--profile", "l4", "status")
            self.assertEqual(code, 0, err)
            self.assertIn("i-1 has terminated (lifetime limit", out)
            for action in ("up", "ssh"):
                code, _, err = self.run_cli(aws, "--profile", "l4", action)
                self.assertEqual(code, 1)
                self.assertIn("i-1 has terminated", err)
            code, out, err = self.down(aws, "--discard")
            self.assertEqual(code, 0, err)
            self.assertIn("i-1 has already terminated", out)
            self.assertIn("Anything not collected is gone.", out)


class CollectTest(Case):
    """The real remote command runs under /bin/sh through a fake ssh, as sshd would run it."""

    def setUp(self):
        super().setUp()
        bin_dir, self.home, self.state = self.tmp / "bin", self.tmp / "home", self.tmp / "state"
        for directory in (bin_dir, self.home, self.state):
            directory.mkdir()
        (bin_dir / "ssh").write_text(
            '#!/bin/sh\nfor last; do :; done\ncd "$FAKE_HOME" || exit 1\n'
            'if [ -e "$FAKE_STATE/hashed" ]; then eval "$FAKE_MUTATE"; fi\n'
            ': > "$FAKE_STATE/hashed"\nexec /bin/sh -c "$last"\n')
        (bin_dir / "sudo").write_text('#!/bin/sh\n[ "$1" = -n ] || exit 9\nshift\n: > "$FAKE_STATE/sudo"\nexec "$@"\n')
        for tool in bin_dir.iterdir():
            tool.chmod(0o755)
        os.environ.update(PATH=f"{bin_dir}{os.pathsep}{os.environ['PATH']}",
                          FAKE_HOME=str(self.home), FAKE_STATE=str(self.state))
        self.write("run/adapter model.bin", b"weights")
        self.write("run/$(touch pwned);'q\"/log", b"log")
        self.destination = self.tmp / "evidence" / "seed 1"

    def write(self, name, data):
        path = self.home / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)

    def collect(self, *paths, mutate=":", destination=None, flags=()):
        (self.state / "hashed").unlink(missing_ok=True)
        os.environ["FAKE_MUTATE"] = mutate
        aws = FakeAWS(stack(), [instance()])
        return self.run_cli(aws, "--profile", "l4", "collect", *(paths or ["run"]),
                            "--to", str(destination or self.destination), *flags)

    def assert_nothing_left(self):
        parent = self.destination.parent
        self.assertEqual(list(parent.iterdir()) if parent.exists() else [], [])

    def test_success_with_hostile_names(self):
        self.write("$(touch pwned) file", b"x")
        code, _, err = self.collect("run/", "$(touch pwned) file", flags=["--sudo"])
        self.assertEqual(code, 0, err)
        self.assertTrue((self.state / "sudo").exists())
        self.assertFalse(list(self.tmp.rglob("pwned")))
        marker = json.loads((self.destination / ec2.MARKER).read_text())
        self.assertEqual((marker["instance_id"], marker["instance_type"]), ("i-1", "g6.2xlarge"))
        self.assertEqual(set(marker["files"]),
                         {"run/adapter model.bin", "run/$(touch pwned);'q\"/log", "$(touch pwned) file"})
        self.assertEqual(marker["files"]["run/adapter model.bin"],
                         {"size": 7, "sha256": hashlib.sha256(b"weights").hexdigest()})
        self.assertEqual((self.destination / "run/adapter model.bin").read_bytes(), b"weights")
        for path in [self.destination, *self.destination.rglob("*")]:
            self.assertEqual(path.stat().st_mode & 0o777, 0o700 if path.is_dir() else 0o600, path)
        ec2.check_collection(self.destination, "i-1")

    def test_corrupted_missing_and_extra_file(self):
        for mutate, message in (
            ("printf tampered > 'run/adapter model.bin'", "changed 'run/adapter model.bin'"),
            ("rm 'run/adapter model.bin'", "missing 'run/adapter model.bin'"),
            ("echo > run/new", "extra 'run/new'"),
        ):
            with self.subTest(message=message):
                self.write("run/adapter model.bin", b"weights")
                code, _, err = self.collect(mutate=mutate)
                self.assertEqual(code, 1)
                self.assertIn(message, err)
                self.assert_nothing_left()

    def test_failed_transfer(self):
        code, _, err = self.collect(mutate="echo link-lost >&2; exit 255")
        self.assertEqual(code, 1)
        self.assertIn("Transfer failed", err)
        self.assertIn("link-lost", err)
        self.assert_nothing_left()

    def test_unsafe_members(self):
        for name, kind in (("../escape", tarfile.REGTYPE), ("/abs", tarfile.REGTYPE),
                           ("run/link", tarfile.SYMTYPE), ("run/fifo", tarfile.FIFOTYPE)):
            with self.subTest(name=name):
                with tarfile.open(self.state / "bad.tar", "w") as archive:
                    info = tarfile.TarInfo(name)
                    info.type, info.linkname = kind, "/etc/passwd"
                    archive.addfile(info)
                code, _, err = self.collect(mutate='cat "$FAKE_STATE/bad.tar"; exit 0')
                self.assertEqual(code, 1)
                self.assertIn("Refusing unsafe archive member", err)
                self.assert_nothing_left()

    def test_remote_symlink_and_special_file(self):
        (self.home / "run" / "link").symlink_to("/etc/hosts")
        code, _, err = self.collect()
        self.assertEqual(code, 1)
        self.assertIn("not a regular file or directory: 'run/link'", err)
        (self.home / "run" / "link").unlink()
        os.mkfifo(self.home / "run" / "fifo")
        code, _, err = self.collect()
        self.assertEqual(code, 1)
        self.assertIn("not a regular file or directory: 'run/fifo'", err)
        self.assert_nothing_left()

    def test_target_and_existing_destination(self):
        code, _, err = self.collect(destination=self.tmp / "target" / "x" / "out")
        self.assertEqual(code, 1)
        self.assertIn("inside a target directory", err)
        self.assertFalse((self.tmp / "target").exists())
        code, _, err = self.collect(destination=self.home)
        self.assertIn("already exists", err)

    def test_basename_collision_and_parent_paths(self):
        code, _, err = self.collect("a/log", "b/log")
        self.assertEqual(code, 1)
        self.assertIn("'a/log' and 'b/log' share the name 'log'", err)
        for path in ("run/..", ".", "/"):
            code, _, err = self.collect(path)
            self.assertIn("name a file or directory without '..'", err)
        self.assert_nothing_left()


if __name__ == "__main__":
    unittest.main()
