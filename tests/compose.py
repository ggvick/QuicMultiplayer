"""Render with a clean interpolation environment. Never print expanded secrets."""

import json
import os
import subprocess
from pathlib import Path

names = {
    line.split("=", 1)[0]
    for line in Path(".env.example").read_text().splitlines()
    if line.startswith("QM_")
}
inline = {"QM_TLS_KEY", "QM_TLS_CERT", "QM_GAMES_JSON"}
for alternate in (False, True):
    settings = {
        "PATH": os.environ["PATH"],
        "HOME": os.environ["HOME"],
        "DNS_PROVIDER": "example",
        "ACME_EMAIL": "operator@example.test",
        **{name: "sensitive_value" for name in inline},
    }
    if alternate:
        settings.update(
            EDGE_NETWORK="alternate_net",
            EDGE_IP="172.29.52.9",
            ROUTE="blue",
            BACKEND_HOST="blue-service",
            HTTPS_ENTRY="blueapi",
            UDP_ENTRY="blueudp",
            RESOLVER="bluecert",
            API_NAME="different.test",
            WT_NAME="different.test",
            EDGE_TCP_PORT="12443",
            EDGE_TCP_TARGET="13443",
            EDGE_UDP_PORT="16443",
            EDGE_UDP_TARGET="19443",
            API_SUFFIX=":12443",
            WT_PORT="16443",
            HTTP_TARGET="14080",
            QUIC_TARGET="15443",
            HTTP_PORT="12443",
            QUIC_PORT="16443",
            QM_HEALTH_PORT="19090",
            USE_LABELS="true",
            STORE_HOST_DIR="/srv/alternate",
            READER_DIR="/input",
            EDGE_STORE_DIR="/output",
            STORE_NAME="renewals.json",
            UDP_TIMEOUT="50s",
            EDGE_WRITE_TIMEOUT="65s",
        )
    for path in [
        "compose.yaml",
        "deploy/portainer.yml",
        "deploy/split.yml",
        "deploy/traefik.yml",
        "deploy/edge.yml",
    ]:
        local = path in ["compose.yaml", "deploy/portainer.yml"]
        env = settings.copy()
        if alternate and local:
            env.update(
                QM_HTTP_BIND="0.0.0.0:14080",
                QM_QUIC_BIND="0.0.0.0:15443",
                QM_HTTPS_URL="https://different.test:12443",
                QM_WT_URL="https://different.test:16443/v1/transport",
            )
        rendered = json.loads(
            subprocess.check_output(
                [
                    "docker",
                    "compose",
                    "--env-file",
                    "/dev/null",
                    "-f",
                    path,
                    "config",
                    "--format",
                    "json",
                ],
                env=env,
            )
        )
        assert "sensitive_value" not in json.dumps(rendered)
        if path.endswith("/edge.yml"):
            edge = rendered["services"]["edge"]
            assert {p["protocol"] for p in edge["ports"]} == {"tcp", "udp"}
            if alternate:
                assert "--entrypoints.blueudp.udp.timeout=50s" in edge["command"]
                assert (
                    "--certificatesresolvers.bluecert.acme.storage=/output/renewals.json"
                    in edge["command"]
                )
                assert rendered["networks"]["edge"]["name"] == "alternate_net"
            continue
        app = rendered["services"]["qm"]
        v = app["environment"]
        assert set(v) == names - inline
        assert v["QM_GAMES_JSON_FILE"]
        if local:
            assert app["volumes"][0]["target"] == "/run/qm"
            assert v["QM_TLS_KEY_FILE"] == "/run/qm/tls.key"
            assert v["QM_HTTP_BIND"].startswith("0.0.0.0:")
            assert v["QM_QUIC_BIND"].startswith("0.0.0.0:")
        assert (
            app["read_only"]
            and app["user"] == "65532:65532"
            and app["cap_drop"] == ["ALL"]
        )
        assert all(m["read_only"] for m in app.get("volumes", []))
        assert all("docker.sock" not in m["source"] for m in app.get("volumes", []))
        expected = {"tcp", "udp"} if local else {"udp"} if "split" in path else set()
        assert {p["protocol"] for p in app.get("ports", [])} == expected
        if alternate:
            assert (
                v["QM_HTTP_BIND"] == "0.0.0.0:14080"
                and v["QM_QUIC_BIND"] == "0.0.0.0:15443"
            )
            assert v["QM_HTTPS_URL"] == "https://different.test:12443"
            assert v["QM_WT_URL"] == "https://different.test:16443/v1/transport"
            if not local:
                assert v["QM_TRUSTED_CIDRS"] == "172.29.52.9/32"
            if "traefik" in path:
                assert v["QM_TRAEFIK_ACME_FILE"] == "/input/renewals.json"
                assert (
                    app["labels"]["traefik.http.routers.blue.rule"]
                    == "Host(`different.test`)"
                )
                assert (
                    app["labels"]["traefik.udp.routers.blue.entrypoints"] == "blueudp"
                )
                assert (
                    app["labels"]["traefik.udp.services.blue.loadbalancer.server.port"]
                    == "15443"
                )
                assert (
                    app["labels"]["traefik.http.services.blue.loadbalancer.server.port"]
                    == "14080"
                )
print(
    "Five Compose files, both variable sets, listener targets, labels and port isolation passed"
)
