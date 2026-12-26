# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
"""the repository runtime controller on Docker.

Same controller (`kubernetes_runtime_controller.RuntimeController`), same configuration file and schema
(`/etc/codegraph-runtime/config.json`), same rendered runtime (`kubernetes_resources.render`), same lifecycle and status
codes as Kubernetes; only the backend differs (`docker_runtime_api.DockerAPI`). The configuration adds a `docker`
section: {"network": Docker network of the runtimes, "stateVolume": volume holding Secrets/ConfigMaps,
"stateRoot": its mount path here}.
"""
import json
import os
from pathlib import Path

from .database import get_engine
from .docker_runtime_api import DockerAPI
from .kubernetes_runtime_controller import KEYS, MANAGED, OWNER, INSTALLATION, REGISTRY, RuntimeController, config_path, mcp_probe, serve
from .repository_runtime import repository_mode


def docker_api(config):
    docker = config.get("docker")
    if not isinstance(docker, dict):
        raise ValueError("DOCKER_CONFIG_INVALID")
    return DockerAPI(config["namespace"], docker.get("network"), docker.get("stateRoot", "/runtime-state"),
                     docker.get("stateVolume"), helper_image=config.get("image"))


def prepare(api, config, embedding_key_file):
    """The objects an operator provides on Kubernetes: router registry/keys and the embedding key Secret."""
    api.bootstrap(REGISTRY, KEYS)
    service = config.get("embeddingService")
    if service:
        api.seed_secret(service["keySecret"], "api-key", embedding_key_file,
                        {MANAGED: OWNER, INSTALLATION: config["namespace"]})


def main():
    if not repository_mode():
        raise ValueError("REPOSITORY_SCOPE_UNSUPPORTED")
    config_text = config_path().read_text()
    config = json.loads(config_text)
    engine = get_engine(os.environ["DATABASE_URL"])
    if engine.dialect.name != "postgresql":
        raise ValueError("K8S_POSTGRES_REQUIRED")
    api = docker_api(config)
    prepare(api, config, os.getenv("EMBEDDING_KEY_FILE", "/run/secrets/embedding_api_key"))
    serve(RuntimeController(engine, api, config, mcp_probe), engine, config_text)


if __name__ == "__main__":
    main()
