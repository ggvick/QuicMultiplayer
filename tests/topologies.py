"""Disposable Docker networks only. No host mounts or daemon socket in containers."""

import io
import ipaddress
import json
import os
import pty
import secrets
import select
import subprocess as sp
import sys
import tarfile
import time
from pathlib import Path

from fixtures import PEM, Authority

D = (
    ["docker"]
    if sp.run(["docker", "info"], check=False, capture_output=True).returncode == 0
    else ["sudo", "-n", "docker"]
)
EDGE = "traefik:v3.7.15"
PEBBLE = "ghcr.io/letsencrypt/pebble@sha256:0c81f05db371f436c97fb894bd6d2ab8fc9c8e2ce40f8bef8a8e15941bcd75ef"
NODE = "node:24-bookworm-slim"
IMAGE = os.environ.get("TEST_IMAGE", "quicmultiplayer:local")


def docker(*args, data=None, check=True):
    result = sp.run(
        D + list(args), input=data, check=False, capture_output=True, timeout=120
    )
    if check and result.returncode:
        msg = result.stderr.decode(errors="ignore")
        # Deliberately avoid printing Docker commands, env or raw service logs.
        raise RuntimeError(
            "Docker "
            + args[0]
            + " failed "
            + ",".join(
                k
                for k in [
                    "not found",
                    "No such",
                    "already in use",
                    "permission denied",
                    "invalid",
                    "not running",
                    "not a directory",
                    "denied",
                    "executable file",
                    "read-only",
                    "No such file",
                ]
                if k in msg
            )
        )
    return (
        (result.stdout + (result.stderr if args[0] == "logs" else b""))
        .decode(errors="ignore")
        .strip()
    )


def upload(cid, files, owner=65532, target="/"):
    data = io.BytesIO()
    with tarfile.open(fileobj=data, mode="w") as tar:
        for name, content in files.items():
            item = tarfile.TarInfo(name)
            item.uid = item.gid = owner
            if content is None:
                item.type = tarfile.DIRTYPE
                item.mode = 0o700
                tar.addfile(item)
            else:
                item.mode = 0o700 if name.endswith("driver") else 0o600
                item.size = len(content)
                tar.addfile(item, io.BytesIO(content))
    docker("cp", "-a", "-", cid + ":" + target, data=data.getvalue())


def status(cid):
    out = docker("exec", "-t", cid, "/qm", "status", "--json", check=False)
    if not out:
        # Some Docker proxies return no stdout without a PTY.
        import shlex

        cmd = shlex.join(D + ["exec", "-it", cid, "/qm", "status", "--json"])
        out = (
            sp.run(
                ["script", "-qec", cmd, "/dev/null"],
                check=False,
                capture_output=True,
                timeout=5,
            )
            .stdout.decode()
            .strip()
        )
    if not out:
        raise RuntimeError("no CLI stdout")
    assert "PRIVATE KEY" not in out and "Account" not in out
    if "{" not in out:
        raise RuntimeError("no JSON status via PTY " + str(len(out)))
    return json.loads(out[out.index("{") : out.rindex("}") + 1])


def dashboard(cid):
    master, slave = pty.openpty()
    import termios

    termios.tcsetwinsize(slave, (30, 110))
    proc = sp.Popen(
        D + ["exec", "-it", cid, "/qm", "tui"], stdin=slave, stdout=slave, stderr=slave
    )
    os.close(slave)
    output = b""
    try:
        end = time.time() + 8
        while time.time() < end:
            if select.select([master], [], [], 0.25)[0]:
                output += os.read(master, 8192)
                if b"OVERVIEW" in output:
                    break
        os.write(master, b"\t\t\t")
        time.sleep(0.35)
        os.write(master, b"rq")
        while proc.poll() is None and time.time() < end + 3:
            if select.select([master], [], [], 0.15)[0]:
                try:
                    output += os.read(master, 8192)
                except OSError:
                    break
        assert (
            proc.wait(timeout=3) == 0
            and b"OVERVIEW" in output
            and b"CERTIFICATE" in output
        )
        assert all(
            word not in output
            for word in [b"PRIVATE KEY", b"Account", b"Certificates", b"SDP"]
        )
    finally:
        os.close(master)
        if proc.poll() is None:
            proc.kill()


def test(mode, alternate):
    full = mode == "traefik"
    proxy = mode != "standalone"
    name = "qm-lab-" + secrets.token_hex(5)
    net = name + ("-blue" if alternate else "-edge")
    volume = name + "-store"
    config_volume = name + "-config"
    runtime_volume = name + "-runtime"
    ids = []
    domain = "different.test" if alternate else "qm.example.com"
    api, udp, http, quic, challenge = (
        (12443, 16443, 14080, 15443, 15002)
        if alternate
        else (443, 8443, 8080, 8443, 5002)
    )
    if not proxy:
        http = api = 12443 if alternate else 10443
    if not full:
        quic = udp
    secure, relay, resolver = (
        ("blueapi", "blueudp", "bluecert") if alternate else ("secure", "relay", "qm")
    )
    store = "renewals.json" if alternate else "acme.json"
    backend = "blue-node" if alternate else "qm-backend"
    profile = "http://" + backend + ":" + str(http)
    url = "https://" + domain + (":" + str(api) if api != 443 else "")
    wt_host = "transport.different.test" if full and alternate else domain
    wt = "https://" + wt_host + ":" + str(udp) + "/v1/transport"
    ca = Authority()
    root = ca.cert.public_bytes(PEM)
    leaf, key = ca.leaf([domain])

    def create(*args):
        cid = docker(
            "create",
            "--network",
            net,
            "--cap-drop",
            "ALL",
            "--security-opt",
            "no-new-privileges",
            *args,
        )
        ids.append(cid)
        return cid

    def inspect(cid, fmt):
        return docker("inspect", "--format", fmt, cid)

    def start(cid):
        docker("start", cid)

    def wait(cid):
        return docker("wait", cid) == "0"

    def running(cid):
        return inspect(cid, "{{.State.Running}}") == "true"

    def clues(cid):
        logs = docker("logs", cid, check=False)
        words = [
            "permission denied",
            "read-only",
            "field not found",
            "waiting",
            "unable to generate",
            "Unable to obtain",
            "timeout",
            "no such host",
            "unknown authority",
            "challenge failed",
            "cannot read",
            "invalid port",
            "unprivileged",
            "SAN mismatch",
            "not found",
            "not configured",
            "MODULE_NOT_FOUND",
            "EACCES",
            "root unavailable",
            "trusted HTTPS readiness failed",
        ]
        print("Diagnostic categories", [w for w in words if w in logs], flush=True)

    print(mode, "alternate" if alternate else "default", flush=True)
    docker("network", "create", "--internal", net)
    try:
        subnet = json.loads(docker("network", "inspect", net))[0]["IPAM"]["Config"][0][
            "Subnet"
        ]
        docker("network", "rm", net)
        docker("network", "create", "--internal", "--subnet", subnet, net)
        edge_ip = str(ipaddress.ip_network(subnet)[5])
        files = {"games.json": Path(".local/dev/games.json").read_bytes()}
        env = {
            "QM_PROXY": str(proxy).lower(),
            "QM_HTTPS_URL": url,
            "QM_WT_URL": wt,
            "QM_HTTP_BIND": f"0.0.0.0:{http}",
            "QM_QUIC_BIND": f"0.0.0.0:{quic}",
            "QM_GAMES_JSON_FILE": "/run/qm/games.json",
            "QM_TLS_RELOAD_INTERVAL_S": "2",
            "QM_POLL_MS": "1100",
            "QM_HEALTH_PORT": "19090" if alternate else "9080",
        }
        if proxy:
            env["QM_TRUSTED_CIDRS"] = edge_ip + "/32"
        opts = [
            "--network-alias",
            backend,
            "--read-only",
            "--user",
            "65532:65532",
            "--memory",
            "512m",
            "--pids-limit",
            "128",
            "--cpus",
            "2",
        ]
        if full:
            docker("volume", "create", volume)
            # Only initialize a new test volume. The real Traefik process creates the 0600 file.
            docker(
                "run",
                "--rm",
                "--network",
                "none",
                "-v",
                volume + ":/state",
                NODE,
                "node",
                "-e",
                "const fs=require('fs');fs.mkdirSync('/state/qm',{mode:0o700});fs.chownSync('/state/qm',65532,65532)",
            )
            opts += ["-v", volume + ":/reader:ro"]
            env.update(
                QM_TLS_SOURCE="traefik_acme",
                QM_TRAEFIK_RESOLVER=resolver,
                QM_TRAEFIK_ACME_FILE="/reader/qm/" + store,
            )
            pebble = create(
                "--network-alias",
                "issuer.test",
                "--user",
                "65532:65532",
                "-e",
                "PEBBLE_VA_NOSLEEP=1",
                "-e",
                "PEBBLE_WFE_NONCEREJECT=0",
                PEBBLE,
                "-config",
                "/lab/ca.json",
            )
            pcert, pkey = ca.leaf(["issuer.test"])
            config = {
                "pebble": {
                    "listenAddress": "0.0.0.0:14000",
                    "managementListenAddress": "0.0.0.0:15000",
                    "certificate": "/lab/cert",
                    "privateKey": "/lab/key",
                    "httpPort": challenge,
                    "tlsPort": 5001,
                    "profiles": {
                        "default": {"description": "lab", "validityPeriod": 7776000}
                    },
                }
            }
            upload(
                pebble,
                {
                    "lab": None,
                    "lab/ca.json": json.dumps(config).encode(),
                    "lab/cert": pcert,
                    "lab/key": pkey,
                },
            )
            start(pebble)
        else:
            opts += [
                "--network-alias",
                (
                    ("alternate-relay.test" if alternate else "relay.test")
                    if proxy
                    else domain
                ),
                "-p",
                f"127.0.0.1::{quic}/udp",
            ]
            if proxy:
                relay_host = "alternate-relay.test" if alternate else "relay.test"
                env["QM_WT_URL"] = wt.replace(domain, relay_host)
                leaf, key = ca.leaf([domain, relay_host])
            else:
                opts += ["-p", f"127.0.0.1::{http}/tcp"]
            files.update({"chain.pem": leaf, "tls.key": key})
            env.update(
                QM_TLS_CERT_FILE="/run/qm/chain.pem",
                QM_TLS_KEY_FILE="/run/qm/tls.key",
            )
        docker("volume", "create", runtime_volume)
        seed = create("-v", runtime_volume + ":/runtime", NODE, "true")
        upload(seed, files, target="/runtime")
        for setting, value in env.items():
            opts += ["-e", setting + "=" + value]
        qm = create(*opts, "-v", runtime_volume + ":/run/qm:ro", IMAGE)
        names = {v.split("=", 1)[0] for v in json.loads(inspect(qm, "{{json .Config.Env}}"))}
        assert names.isdisjoint({"QM_TLS_CERT", "QM_TLS_KEY", "QM_GAMES_JSON"})
        assert all(not v["RW"] for v in json.loads(inspect(qm, "{{json .Mounts}}")))
        start(qm)
        ports = json.loads(inspect(qm, "{{json .HostConfig.PortBindings}}")) or {}
        assert len(ports) == (0 if full else 1 if proxy else 2)
        if proxy:
            assert all(k.endswith("/udp") for k in ports)
        time.sleep(0.3)
        if not running(qm):
            clues(qm)
            raise RuntimeError("QM startup")
        if full:
            assert running(pebble)
            # With no keys or mounted files a separate viewer in this network
            # namespace can read the same private surface.
            viewer = docker(
                "create",
                "--network",
                "container:" + qm,
                "--read-only",
                "--cap-drop",
                "ALL",
                "--user",
                "65532:65532",
                "-e",
                "QM_HEALTH_PORT=" + env["QM_HEALTH_PORT"],
                IMAGE,
                "status",
                "--json",
            )
            ids.append(viewer)
            start(viewer)
            assert wait(viewer)
            assert (
                json.loads(docker("logs", viewer))["certificate"]["state"] == "waiting"
            )

            state = status(qm)
            assert (
                state["overview"]["api_ready"] and not state["overview"]["quic_ready"]
            )
            print("empty store, fallback-ready, zero QM publications", flush=True)
        if proxy:
            settings = {
                "HTTPS_ENTRY": secure,
                "UDP_ENTRY": relay,
                "RESOLVER": resolver,
                "API_NAME": domain,
                "WT_NAME": wt_host,
                "BACKEND_HOST": backend,
                "HTTP_TARGET": str(http),
                "QUIC_TARGET": str(quic),
            }
            params = [
                "--read-only",
                "--ip",
                edge_ip,
                "--network-alias",
                domain,
                "--user",
                "65532:65532",
            ]
            if wt_host != domain:
                params += ["--network-alias", wt_host]
            for k, v in settings.items():
                params += ["-e", k + "=" + v]
            flags = [
                f"--entrypoints.{secure}.address=:{api}/tcp",
                f"--entrypoints.{secure}.transport.respondingtimeouts.writetimeout=60s",
                "--providers.file.directory=/config/routes",
            ]
            assets = {"lab": None, "lab/ca.pem": root, "routes": None}
            if full:
                params += ["-v", volume + ":/writer:rw"]
                acme = f"--certificatesresolvers.{resolver}.acme."
                flags += [
                    f"--entrypoints.{relay}.address=:{udp}/udp",
                    f"--entrypoints.{relay}.udp.timeout=60s",
                    f"--entrypoints.lab.address=:{challenge}/tcp",
                    acme + "email=lab@example.test",
                    acme + "storage=/writer/qm/" + store,
                    acme + "caserver=https://issuer.test:14000/dir",
                    acme + "cacertificates=/config/lab/ca.pem",
                    acme + "httpchallenge.entrypoint=lab",
                    acme + ("keytype=RSA2048" if alternate else "keytype=EC256"),
                ]
                assets["routes/qm.yml"] = Path("deploy/traefik-routes.yml").read_bytes()
            else:
                assets.update(
                    {
                        "lab/leaf": leaf,
                        "lab/key": key,
                        "routes/qm.yml": json.dumps(
                            {
                                "tls": {
                                    "certificates": [
                                        {
                                            "certFile": "/config/lab/leaf",
                                            "keyFile": "/config/lab/key",
                                        }
                                    ]
                                },
                                "http": {
                                    "routers": {
                                        "api": {
                                            "entryPoints": [secure],
                                            "rule": "Host(`" + domain + "`)",
                                            "tls": {},
                                            "service": "api",
                                        }
                                    },
                                    "services": {
                                        "api": {
                                            "loadBalancer": {
                                                "servers": [{"url": profile}]
                                            }
                                        }
                                    },
                                },
                            }
                        ).encode(),
                    }
                )
            docker("volume", "create", config_volume)
            seed = create("-v", config_volume + ":/config", NODE, "true")
            upload(seed, assets, target="/config")
            edge = create(*params, "-v", config_volume + ":/config:ro", EDGE, *flags)
            start(edge)
            if full:
                for _ in range(35):
                    time.sleep(0.6)
                    if not running(edge):
                        break
                    if status(qm).get("overview", {}).get("quic_ready"):
                        break
                else:
                    clues(pebble)
                    clues(edge)
                    clues(qm)
                    raise RuntimeError("issuance timeout")
                if not running(edge):
                    clues(edge)
                    raise RuntimeError("proxy failed")
                assert status(qm)["certificate"]["hosts"] == [wt_host]
                docker("exec", qm, "/qm", "check-config")
                # Stat only. Never dump or transfer the store out of its volume.
                verify = create(
                    "--user",
                    "65532:65532",
                    "--read-only",
                    "-v",
                    volume + ":/meta:ro",
                    NODE,
                    "node",
                    "-e",
                    "const fs=require('fs');for(const [p,m] of [['/meta/qm',448],['/meta/qm/"
                    + store
                    + "',384]]){let s=fs.statSync(p);if((s.mode&511)!==m||s.uid!==65532)process.exit(1)}",
                )
                start(verify)
                assert wait(verify)
                print("Pebble HTTP-01 issuance loaded via read-only volume", flush=True)
                dashboard(qm)
                print("shell-free status and interactive dashboard passed", flush=True)
        options = [
            "--user",
            "1000:1000",
            "-w",
            "/proof",
            "-e",
            "TEST_URL=" + url,
            "-e",
            "DRIVER=/proof/driver",
            "-e",
            "NODE_EXTRA_CA_CERTS=/proof/root.pem",
        ]
        if full:
            options += ["-e", "PEBBLE=1"]
        client = create(*options, NODE, "node", "tests/docker-client.mjs")
        upload(
            client,
            {
                "proof": None,
                "proof/root.pem": root,
                "proof/driver": Path(".local/driver").read_bytes(),
            },
            1000,
        )
        src = [
            "node_modules/@qm",
            "node_modules/jose",
            "sdk/browser/dist",
            "sdk/server/dist",
            "sdk/browser/package.json",
            "sdk/server/package.json",
            "package.json",
            "crates/qm-protocol/vectors.json",
            "tests/sdk.test.ts",
            "tests/relay.mjs",
            "tests/docker-client.mjs",
        ] + [".local/dev/" + n + ".pem" for n in ["guest-a", "guest-b", "club-a"]]
        tar = sp.check_output(["tar", "--owner=1000", "--group=1000", "-cf", "-", *src])
        docker("cp", "-a", "-", client + ":/proof", data=tar)
        start(client)
        if not wait(client):
            if proxy:
                clues(edge)
            clues(client)
            for line in docker("logs", client, check=False).splitlines():
                if line.startswith("verification failed"):
                    print(line[:180])
            raise RuntimeError("test clients failed")
        print(
            "two games, replay, isolation, concurrent clients, trusted HTTPS and QUIC passed",
            flush=True,
        )
        docker("stop", "-t", "12", qm)
        assert inspect(qm, "{{.State.ExitCode}}") == "0"
    finally:
        for cid in reversed(ids):
            docker("rm", "-f", cid, check=False)
        docker("volume", "rm", runtime_volume, check=False)
        if proxy:
            docker("volume", "rm", config_volume, check=False)
        if full:
            docker("volume", "rm", volume, check=False)
        docker("network", "rm", net, check=False)


if __name__ == "__main__":
    for image in [NODE, EDGE, PEBBLE]:
        if not docker("image", "inspect", "--format", "{{.Id}}", image, check=False):
            docker("pull", image)
    for mode in sys.argv[1:] or ["traefik", "split", "standalone"]:
        for alt in [False, True]:
            test(mode, alt)
