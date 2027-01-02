# EC2 test host

This host provides a separate network for the experiments in [Phase 0](phase-0.md). Use public inputs or synthetic data for each experiment.

## Requirements

Install AWS CLI v2, Python 3.9 or later, and OpenSSH on the Mac. AWS needs permission to manage the CloudFormation stack and its EC2 resources. CloudFormation also reads the public Ubuntu AMI parameter from Systems Manager. The Mac must have an SSH agent available through `SSH_AUTH_SOCK`.

Authenticate with the standard AWS CLI credential chain. An existing `aws login` session can refresh temporary credentials during a run. Use `AWS_PROFILE` to select a named profile. [AWS CLI sign-in](https://docs.aws.amazon.com/cli/latest/userguide/cli-configure-sign-in.html)

Provision an EC2 key pair in the target region before you run the script. Load its private key into the Mac SSH agent. Every host in that region can reuse the same key pair. You can provision the same public key under the same key name in multiple regions.

Set the Hydra settings in your shell or copy `.env.example` to `.env` in the repository root. The file supplies `HYDRA_EC2_*` settings. It accepts literal assignments, an optional `export` prefix, paired quotes, and whole-line comments. Caller environment variables override settings from the file.

- `HYDRA_EC2_KEY_NAME`: name of an existing EC2 key pair in the target region.
- `HYDRA_EC2_SSH_CIDR`: the Mac's single public IPv4 address in `/32` CIDR notation.
- Set `HYDRA_EC2_VEILID_PEER_CIDR` to one peer public IPv4 `/32` to allow inbound TCP and UDP port 5150. Leave it unset for SSH-only ingress.
- Set `HYDRA_EC2_SERVICE_PORTS=open` to add security group ingress for TCP 443, TCP 8443, and UDP 7842 from any address. The default is `closed`, which keeps SSH-only ingress. Use `open` only for hosts that run the services in [Hydra services](services.md). The host firewall that `scripts/hydra-services` installs enforces the source allowlist.
- `HYDRA_EC2_SUBNET_ID`: optional subnet ID. Without it, the script uses a subnet in the default VPC. The subnet must be public.
- `HYDRA_EC2_ARCH` selects `amd64` (default) or `arm64`. The `arm64` setting uses the Ubuntu Server Minimal 24.04 arm64 AMI and accepts a `t4g` size or `c6g.large`. The default size is `t3.nano` for `amd64` and `t4g.nano` for `arm64`. The script rejects an instance type that does not match the architecture.
- `HYDRA_EC2_INSTANCE_TYPE` selects the size. The default `t3.nano` or `t4g.nano` has 512 MiB of memory and standard CPU credits. The `c6g.large` is not burstable and has no CPU credit specification. These hosts run prebuilt static Linux binaries on Ubuntu Server Minimal 24.04 LTS. [Amazon EC2 T3 specifications](https://aws.amazon.com/ec2/instance-types/t3/)
- `HYDRA_EC2_SSH_PUBLIC_KEY`: optional path to a local public key. SSH uses it to select an identity from the agent.

## Run an experiment

Use this command syntax.

```text
./scripts/ec2-test [--region REGION] [--name NAME] [--profile {default,l4}] {up,status,ssh,collect,down}
```

The default region is `us-west-2`. The default name is `phase0`. Each region and name identifies an independent stack.

1. Run `./scripts/ec2-test up` to create the host. A second `up` for the same region and name reuses the stack.
2. Run `./scripts/ec2-test status` to inspect the stack and host.
3. Run `./scripts/ec2-test ssh` to open an SSH session. SSH can take additional time to become ready after the instance starts.
4. Run the experiment in [Phase 0](phase-0.md). Record the host and software versions with the results.
5. Run `./scripts/ec2-test down` after each test.

For a remote command, run `./scripts/ec2-test ssh uname -a`. Use the same region and name for all commands in a test. For example, `./scripts/ec2-test --region us-east-1 --name trial up` selects a separate stack.

SSH uses the existing Mac agent with agent forwarding disabled. On first use, SSH records the host key under an alias based on the instance ID.

Build the Linux binaries on the Mac with `./scripts/cross-build`, then copy them with `./scripts/cross-build push --name NAME`. See [Cross-build Linux binaries](cross-build.md). EC2 hosts never compile.

To copy other prebuilt Linux probes, stream a tar archive over the same SSH connection. Run this example from the repository root after placing both binaries in `/path/to/linux-binaries`.

```sh
tar -C /path/to/linux-binaries -cf - hydra-veilid-spike hydra-iroh-spike |
  ./scripts/ec2-test ssh tar -xf -
```

Ubuntu Server Minimal omits `iptables` and `ping`. Install `iptables` and `iputils-ping` before running a namespace recovery harness.

If you change the launch settings, run `down` for the old host before you run `up` again.

## L4 GPU host

`--profile l4` selects one `g6.2xlarge` with a pinned AMI in `us-west-2`, an encrypted 135 GiB gp3 root disk, and SSH from `HYDRA_EC2_SSH_CIDR` only. It uses the key, CIDR, subnet, and public key settings above. It ignores the architecture, instance type, Veilid, and service port settings. Give the profile on every command. An l4 command refuses a default stack, and the reverse.

### Launch

```sh
./scripts/ec2-test --profile l4 --name seed42 up --zone us-west-2b --lifetime-minutes 180
./scripts/ec2-test --profile l4 --name seed42 ssh systemctl list-timers hydra-deadline.timer
```

Run the second command after the first launch of a changed template, to confirm that the deadline is armed. The login user is `ubuntu`.

### Collect

```sh
./scripts/ec2-test --profile l4 --name seed42 collect results/seed42 train.log --to ~/hydra-evidence/seed42
```

Remote paths are relative to the remote home directory, or absolute. `~` and wildcards are not expanded. `collect` hashes the files on the host, copies them, and compares the complete set. It creates `--to` only when all files match, with `collection.json` beside them. The directory must be new and outside any `target` directory. Two paths with the same final name are refused. Empty directories are not copied. Symlinks and special files are refused. Add `--sudo` for files that `ubuntu` cannot read.

### Down

```sh
./scripts/ec2-test --profile l4 --name seed42 down --collected ~/hydra-evidence/seed42
```

Use `--discard` instead to delete the host without results. `--collected` checks that the directory came from this instance and that its files are unchanged. An added file, such as `.DS_Store`, fails the check. `down` succeeds only after the instance is `terminated` and the volume and security group are gone. Otherwise it names what remains.

### Cost safety

The host powers off `--lifetime-minutes` after its first boot (default 180, allowed 30 to 360), and poweroff terminates it. The timer runs on the host, so a disconnected Mac does not stop it. Uncollected results are lost. The security group and stack remain after self-termination, so run `down --discard`, or `down --collected DIR`. `status` reports the termination.

### Zones

Without `--zone`, the script picks a default subnet. If creation fails, the script prints the first failure reason and deletes the stack. For `InsufficientInstanceCapacity`, run `up` again with another zone from `us-west-2a` to `us-west-2d`. `up` refuses to create a host while any `g6` instance in the region is not `terminated`, because the vCPU quota fits one.

## Network and teardown

The stack security group permits inbound TCP port 22 only from the configured IPv4 `/32`. When `HYDRA_EC2_VEILID_PEER_CIDR` is set at creation, it also permits TCP and UDP port 5150 from that single peer. When `HYDRA_EC2_SERVICE_PORTS=open` is set at creation, it also permits TCP 443, TCP 8443, and UDP 7842 from any address. It permits outbound traffic. Existing stacks retain their launch settings when `up` is repeated.

If an EC2 peer's public address becomes available after creation, add temporary ingress rules for its public IPv4 address. Get the `SecurityGroupId` from `status`. Run both commands for each receiving host. Replace the region, group ID, and peer CIDR with that host's values.

```sh
aws --region us-west-2 ec2 authorize-security-group-ingress --group-id sg-REPLACE --protocol tcp --port 5150 --cidr PEER_IPV4/32
aws --region us-west-2 ec2 authorize-security-group-ingress --group-id sg-REPLACE --protocol udp --port 5150 --cidr PEER_IPV4/32
```

For a self-hosted Iroh lookup server, allow HTTPS only from each participating host's `/32`:

```sh
aws --region us-west-2 ec2 authorize-security-group-ingress --group-id sg-REPLACE --protocol tcp --port 443 --cidr PEER_IPV4/32
```

These rules last until you revoke them or delete the stack. Skip this step for the peer that you specified at creation. Record the network policy with each result because it affects exposure and direct-path measurements.

`down` deletes the CloudFormation stack, instance, root disk, and per-stack security group. It leaves the existing EC2 key pair and default VPC in place. Compute, disk, public IPv4, and data transfer can incur AWS charges. Run teardown after each test to limit ongoing charges.
