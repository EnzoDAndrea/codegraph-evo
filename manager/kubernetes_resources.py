# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
"""render fresh per-UUID Kubernetes runtimes, never apply them.

Operator supplies UUIDs, private Secret names, PVC/storage and capacity.
The generated registry has only endpoints and Secret file references.
"""
import argparse
import json
from pathlib import Path
from uuid import UUID


def embedding_service(config):
    """the optional embedding service of the repository Pods.

    {"model": alias, "endpoints": [in-cluster http URLs, primary first], "keySecret": name,
     "queryPrefix"/"documentPrefix"/"profileId": optional strings}. None without the section:
    the Pods keep the in-process model (rendering unchanged)."""
    from re import fullmatch
    service = config.get("embeddingService")
    if service is None:
        return None
    endpoints = service.get("endpoints") if isinstance(service, dict) else None
    if (not isinstance(service.get("model"), str) or not fullmatch(r"[A-Za-z0-9][A-Za-z0-9_.-]{0,62}", service["model"])
            or not isinstance(endpoints, list) or not endpoints
            or any(not isinstance(e, str) or not fullmatch(r"http://[a-z0-9.-]+(:[0-9]{1,5})?", e) for e in endpoints)
            or not isinstance(service.get("keySecret"), str)
            or not fullmatch(r"[a-z0-9][a-z0-9.-]{0,251}[a-z0-9]|[a-z0-9]", service["keySecret"])
            or any(not isinstance(service.get(k, ""), str) or len(service.get(k, "")) > 512
                   for k in ("queryPrefix", "documentPrefix", "profileId"))
            or ("concurrency" in service and (type(service["concurrency"]) is not int or not 1 <= service["concurrency"] <= 32))):
        raise ValueError("EMBEDDING_SERVICE_INVALID")
    return service


# builder burst limit 8 vCPU (author 2026-10-17), reservation 6 unchanged.
DEFAULT_RESOURCES = {
    "reader": {"requests": {"cpu": "2", "memory": "8Gi"}, "limits": {"cpu": "2", "memory": "8Gi"}},
    "builder": {"requests": {"cpu": "6", "memory": "12Gi"}, "limits": {"cpu": "8", "memory": "12Gi"}},
}


def _cpu(value):
    from re import fullmatch
    match = isinstance(value, str) and fullmatch(r"([0-9]{1,4})m|([0-9]{1,3}(?:\.[0-9]{1,3})?)", value)
    if not match or float(match.group(1) or 0) / 1000 + float(match.group(2) or 0) <= 0:
        raise ValueError("RUNTIME_RESOURCES_INVALID")
    return float(match.group(1)) / 1000 if match.group(1) else float(match.group(2))


def _memory_gib(value):
    from re import fullmatch
    match = isinstance(value, str) and fullmatch(r"([1-9][0-9]{0,6})(Mi|Gi)", value)
    if not match:
        raise ValueError("RUNTIME_RESOURCES_INVALID")
    return int(match.group(1)) / (1024 if match.group(2) == "Mi" else 1)


def runtime_resources(config):
    """reader/builder requests and limits, `runtimeResources` over the
    defaults; every value is validated and requests never exceed limits."""
    override = config.get("runtimeResources", {})
    if not isinstance(override, dict) or set(override) - set(DEFAULT_RESOURCES):
        raise ValueError("RUNTIME_RESOURCES_INVALID")
    resources = {}
    for role, defaults in DEFAULT_RESOURCES.items():
        given = override.get(role, {})
        if not isinstance(given, dict) or set(given) - {"requests", "limits"} or any(
                not isinstance(given.get(kind, {}), dict) or set(given.get(kind, {})) - {"cpu", "memory"}
                for kind in ("requests", "limits")):
            raise ValueError("RUNTIME_RESOURCES_INVALID")
        resources[role] = {kind: dict(defaults[kind], **given.get(kind, {})) for kind in ("requests", "limits")}
        requests, limits = resources[role]["requests"], resources[role]["limits"]
        if _cpu(requests["cpu"]) > _cpu(limits["cpu"]) or _memory_gib(requests["memory"]) > _memory_gib(limits["memory"]):
            raise ValueError("RUNTIME_RESOURCES_INVALID")
    return resources


def builder_mode(config):
    """`sidecar` (a container beside the reader, always on) or `job` (created by the runtime controller)."""
    mode = config.get("builderMode", "sidecar")
    if mode not in ("sidecar", "job"):
        raise ValueError("BUILDER_MODE_INVALID")
    return mode


# removing files needs neither memory nor processors
COLLECT_RESOURCES = {"requests": {"cpu": "50m", "memory": "128Mi"}, "limits": {"cpu": "500m", "memory": "512Mi"}}


def builder_job(config, repository_id, key_secret, name, run="build"):
    """the Job of one repository, from the same container the `sidecar` mode puts beside the reader.

    `run`: `build` serves the requests of the queue and ends; `collect` removes the replaced generations."""
    unbounded = dict(memoryGiB=10**9, cpuCores=10**9, storageGiB=10**9)  # checked where the runtime is rendered
    manifest, _ = render(dict(config, builderMode="sidecar", capacity=unbounded,
                              repositories=[dict(repositoryId=repository_id, keySecret=key_secret)]))
    deployment = next(body for body in manifest["items"] if body["kind"] == "Deployment" and "runtime" in body["spec"]["selector"]["matchLabels"])
    pod = deployment["spec"]["template"]["spec"]
    container = next(item for item in pod["containers"] if item["name"] == "builder")
    container["env"] = [item for item in container["env"] if item["name"] != "CODEGRAPH_SHARED_PID_NAMESPACE"] + [
        dict(name="CODEGRAPH_BUILDER_MODE", value="job"), dict(name="CODEGRAPH_BUILDER_RUN", value=run)]
    if run == "collect":
        container["resources"] = COLLECT_RESOURCES
    used = {mount["name"] for mount in container["volumeMounts"]}
    # never the `runtime` label of the reader: its Service selects by it
    labels = {JOB_LABEL: run}
    return dict(apiVersion="batch/v1", kind="Job", metadata=dict(name=name, namespace=config["namespace"], labels=dict(labels)),
                spec=dict(backoffLimit=3, template=dict(metadata=dict(labels=dict(labels)), spec=dict(
                    restartPolicy="OnFailure", automountServiceAccountToken=False, securityContext=pod["securityContext"],
                    # the data volume is ReadWriteOnce: the node of the reader
                    affinity=dict(podAffinity=dict(requiredDuringSchedulingIgnoredDuringExecution=[dict(
                        labelSelector=dict(matchLabels=deployment["spec"]["selector"]["matchLabels"]),
                        topologyKey="kubernetes.io/hostname")])),
                    containers=[container], volumes=[volume for volume in pod["volumes"] if volume["name"] in used]))))


JOB_LABEL = "codegraph.io/job"


def render(config):
    namespace = config["namespace"]
    image = config["image"]
    repositories = config["repositories"]
    ids = [entry["repositoryId"] for entry in repositories]
    if not ids or len(set(ids)) != len(ids) or any(str(UUID(value)) != value for value in ids):
        raise ValueError("REPOSITORY_REGISTRY_INVALID")
    count = len(ids)
    storage_gib = config.get("generationStorageGiB", 20)
    if type(storage_gib) is not int or storage_gib < 1:
        raise ValueError("INDEX_STORAGE_BUDGET_INVALID")
    service = embedding_service(config)
    if service is None and config.get("model", "jina-code-v2") != "graph-only" and not config.get("modelCachePvc"):
        raise ValueError("MODEL_CACHE_REQUIRED")
    profile = config["capacity"]
    resources = runtime_resources(config)
    # Reserve CPU requests and every memory/storage limit, plus router.
    # The operator adds manager/database/OS needs before supplying availability.
    cpu = sum(_cpu(resources[role]["requests"]["cpu"]) for role in resources)
    memory = sum(_memory_gib(resources[role]["limits"]["memory"]) for role in resources)
    required = dict(memoryGiB=count * memory + 1, cpuCores=count * cpu + 1, storageGiB=count * storage_gib + 5)
    job = builder_mode(config) == "job"
    if job:
        # a reader per repository, a builder per admitted indexing
        builders = config.get("maxActiveBuilders", 1)
        if type(builders) is not int or not 1 <= builders <= 100:
            raise ValueError("BUILDER_MODE_INVALID")
        needs = lambda number, limit: sum(number(resources[role][limit[0]][limit[1]]) * times
                                          for role, times in (("reader", count), ("builder", min(count, builders))))
        required.update(memoryGiB=needs(_memory_gib, ("limits", "memory")) + 1, cpuCores=needs(_cpu, ("requests", "cpu")) + 1)
    if any(type(profile.get(key)) not in (int, float) or profile[key] < value for key, value in required.items()):
        raise ValueError("RUNTIME_CAPACITY_INSUFFICIENT")
    objects = []
    registry = {"schemaVersion": 1, "repositories": []}

    def object(kind, name, **fields):
        return dict(apiVersion="apps/v1" if kind == "Deployment" else "v1", kind=kind,
                    metadata=dict(name=name, namespace=namespace), **fields)

    for entry in repositories:
        value = entry["repositoryId"]
        name = "codegraph-repo-" + value
        key_secret = entry["keySecret"]
        if not key_secret or not isinstance(key_secret, str):
            raise ValueError("REPOSITORY_REGISTRY_INVALID")
        root = "/projects/" + value
        environment = [dict(name=key, value=val) for key, val in {
            "CODEGRAPH_REPOSITORY_ID":value, "CODEGRAPH_WORKSPACE":root,
            "CODEGRAPH_SHARED_PID_NAMESPACE":"true", "CODEGRAPH_PROFILE":"all",
            "EMBEDDING_MODEL":config.get("model", "jina-code-v2"), "MCP_PORT":"8080",
            "MCP_CONNECTION_TIMEOUT":"120000", "MCP_REQUEST_TIMEOUT":"600000"}.items()]
        if "generationStorageGiB" in config:
            environment.append(dict(name="CODEGRAPH_GENERATION_STORAGE_GIB", value=str(storage_gib)))
        if service is not None:
            # the Pods know only the alias and the OpenAI endpoints
            environment = [e for e in environment if e["name"] != "EMBEDDING_MODEL"] + [
                dict(name=key, value=val) for key, val in {
                    "EMBEDDING_MODEL": service["model"],
                    "CODEGRAPH_EMBEDDING_URL": ",".join(service["endpoints"]),
                    "CODEGRAPH_EMBEDDING_TOKEN_FILE": "/run/embedding/api-key",
                    "CODEGRAPH_EMBEDDING_QUERY_PREFIX": service.get("queryPrefix", ""),
                    "CODEGRAPH_EMBEDDING_DOCUMENT_PREFIX": service.get("documentPrefix", ""),
                    "CODEGRAPH_EMBEDDING_PROFILE_ID": service.get("profileId", "")}.items()]
            if "concurrency" in service:
                # embedding requests in flight per builder (1 = one at a time)
                environment.append(dict(name="CODEGRAPH_EMBEDDING_CONCURRENCY", value=str(service["concurrency"])))
        containers = []
        for role in ("reader", "builder"):
            mounts = [dict(name="data", mountPath="/generations", subPath="generations", readOnly=role=="reader"),
                      dict(name="data", mountPath="/query-control", subPath="control"),
                      dict(name="telemetry", mountPath="/telemetry", subPath=value+"/"+role)]
            if role == "reader":
                if not config.get("memoryServiceUrl"):
                    mounts.append(dict(name="data", mountPath="/memory", subPath="memories"))
                mounts.append(dict(name="signals",mountPath="/signals",subPath=value,readOnly=True))
            else:
                mounts.extend([dict(name="projects", mountPath=root, subPath=value, readOnly=True),
                               dict(name="signals", mountPath="/signals", subPath=value)])
            env = environment + [dict(name="CODEGRAPH_QUERY_ROLE", value=role),dict(name="CODEGRAPH_TELEMETRY_DIR",value="/telemetry")]
            if service is not None:
                mounts.append(dict(name="embedding-key", mountPath="/run/embedding", readOnly=True))
            if role == "reader":
                if config.get("memoryServiceUrl"):
                    # memories on the manager's service, one space per repository
                    env.extend([dict(name="CODEGRAPH_MEMORY_SERVICE_URL", value=config["memoryServiceUrl"]),
                                dict(name="CODEGRAPH_MEMORY_SPACE", value=value),
                                dict(name="CODEGRAPH_MEMORY_TOKEN", valueFrom=dict(secretKeyRef=dict(name=name + "-memory", key="token")))])
                else:
                    env.append(dict(name="CODEGRAPH_MEMORY_ROOT", value="/memory"))
                env.append(dict(name="MCP_PROXY_API_KEY", valueFrom=dict(secretKeyRef=dict(name=key_secret, key="api-key"))))
            containers.append(dict(name=role,image=image,env=env,volumeMounts=mounts,
                                   resources=dict(requests=dict(memory=resources[role]["requests"]["memory"],cpu=resources[role]["requests"]["cpu"]),
                                                  limits=dict(memory=resources[role]["limits"]["memory"],cpu=resources[role]["limits"]["cpu"])),
                                   securityContext=dict(runAsUser=10001,runAsGroup=10001,allowPrivilegeEscalation=False)))
            if role == "reader":
                containers[-1].update(
                    startupProbe=dict(httpGet=dict(path="/ping",port=8080),periodSeconds=5,timeoutSeconds=3,failureThreshold=120),
                    readinessProbe=dict(httpGet=dict(path="/ping",port=8080),periodSeconds=10,timeoutSeconds=3,failureThreshold=6),
                    livenessProbe=dict(httpGet=dict(path="/ping",port=8080),periodSeconds=30,timeoutSeconds=3,failureThreshold=6))
        if job:
            # the reader alone; it sees what is published, at a path the engine does not know
            containers = [container for container in containers if container["name"] == "reader"]
            containers[0]["env"] = [item for item in containers[0]["env"] if item["name"] != "CODEGRAPH_SHARED_PID_NAMESPACE"] + [
                dict(name="CODEGRAPH_BUILDER_MODE", value="job"), dict(name="CODEGRAPH_PUBLISHED", value="/published")]
            containers[0]["volumeMounts"].append(dict(name="projects", mountPath="/published", subPath=value, readOnly=True))
        objects.append(object("PersistentVolumeClaim",name,spec=dict(accessModes=["ReadWriteOnce"],
            resources=dict(requests=dict(storage=f"{storage_gib}Gi")),storageClassName=config["storageClass"])))
        # Managers mount shared source/signals PVCs with UUID subdirectories.
        volumes = [dict(name="data",persistentVolumeClaim=dict(claimName=name)),
                   dict(name="projects",persistentVolumeClaim=dict(claimName=config["projectsPvc"])),
                   dict(name="signals",persistentVolumeClaim=dict(claimName=config["signalsPvc"])),
                   dict(name="telemetry",persistentVolumeClaim=dict(claimName=config["telemetryPvc"]))]
        if service is not None:
            volumes.append(dict(name="embedding-key", secret=dict(secretName=service["keySecret"], defaultMode=0o440,
                                                                  items=[dict(key="api-key", path="api-key")])))
        elif config.get("modelCachePvc"):
            volumes.append(dict(name="model-cache",persistentVolumeClaim=dict(claimName=config["modelCachePvc"])))
            for container in containers:
                container["volumeMounts"].append(dict(name="model-cache",mountPath="/home/codegraph/.codegraph/fastembed_cache",readOnly=True))
        initialize = dict(name="initialize-storage",image=image,command=["python3","-c",
            "from pathlib import Path; [Path('/data',p).mkdir(parents=True,exist_ok=True) for p in ('generations','control','telemetry/reader','telemetry/builder','memories')]"],
            securityContext=dict(runAsUser=10001,runAsGroup=10001,allowPrivilegeEscalation=False),volumeMounts=[dict(name="data",mountPath="/data")])
        objects.append(object("Deployment",name,spec=dict(replicas=1,strategy=dict(type="Recreate"),selector=dict(matchLabels={"runtime":name}),
            template=dict(metadata=dict(labels={"runtime":name}),spec=dict(**({} if job else dict(shareProcessNamespace=True)),
                automountServiceAccountToken=False, securityContext=dict(fsGroup=10001),initContainers=[initialize],containers=containers,volumes=volumes)))))
        objects.append(object("Service",name,spec=dict(selector={"runtime":name},ports=[dict(port=8080,targetPort=8080)])))
        registry["repositories"].append(dict(repositoryId=value,state="active",workspaceRoot=root,
            endpoint=f"http://{name}.{namespace}.svc:8080/mcp",keyFile=f"/registry/keys/{value}/api-key"))
    objects.append(object("ConfigMap","codegraph-runtime-registry",data={"registry.json":json.dumps(registry,sort_keys=True)}))
    router_env = [dict(name=key,value=val) for key,val in {"CODEGRAPH_QUERY_ROLE":"router","CODEGRAPH_SIGNAL_ROOT":"/signals","CODEGRAPH_RUNTIME_REGISTRY":"/registry/registry.json",
        "MCP_PORT":"8080","MCP_CONNECTION_TIMEOUT":"120000","MCP_REQUEST_TIMEOUT":"600000"}.items()]
    router_env.append(dict(name="MCP_PROXY_API_KEY",valueFrom=dict(secretKeyRef=dict(name=config["routerKeySecret"],key="api-key"))))
    router_volumes = [dict(name="registry",configMap=dict(name="codegraph-runtime-registry"))]
    router_volumes.append(dict(name="signals",persistentVolumeClaim=dict(claimName=config["signalsPvc"])))
    router_mounts = [dict(name="registry",mountPath="/registry/registry.json",subPath="registry.json",readOnly=True)]
    router_mounts.append(dict(name="signals",mountPath="/signals",readOnly=True))
    for number,entry in enumerate(repositories):
        name = f"key-{number}"
        router_volumes.append(dict(name=name,secret=dict(secretName=entry["keySecret"])))
        router_mounts.append(dict(name=name,mountPath="/registry/keys/"+entry["repositoryId"],readOnly=True))
    objects.append(object("Deployment","codegraph-router",spec=dict(replicas=1,selector=dict(matchLabels={"app":"codegraph-router"}),template=dict(
        metadata=dict(labels={"app":"codegraph-router"}),spec=dict(containers=[dict(name="router",image=image,env=router_env,
            volumeMounts=router_mounts,resources=dict(requests=dict(memory="1Gi",cpu="1"),limits=dict(memory="1Gi",cpu="1")),
            startupProbe=dict(httpGet=dict(path="/ping",port=8080),periodSeconds=5,timeoutSeconds=3,failureThreshold=120),
            readinessProbe=dict(httpGet=dict(path="/ping",port=8080),periodSeconds=10,timeoutSeconds=3,failureThreshold=6))],
            automountServiceAccountToken=False, securityContext=dict(runAsNonRoot=True,runAsUser=10001,runAsGroup=10001,fsGroup=10001),volumes=router_volumes)))))
    objects.append(object("Service","codegraph",spec=dict(selector={"app":"codegraph-router"},ports=[dict(port=8080,targetPort=8080)])))
    return dict(apiVersion="v1",kind="List",items=objects), required
