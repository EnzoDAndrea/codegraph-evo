# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
"""non-secret durable provisioning status on existing settings."""
from .models import ApplicationSetting

CODES = frozenset({
    "RUNTIME_PROVISIONING", "RUNTIME_ACTIVE", "RUNTIME_CAPACITY_INSUFFICIENT", "RUNTIME_RESOURCES_INVALID",
    "MODEL_CACHE_NOT_READY", "K8S_STORAGE_NOT_READY", "K8S_RUNTIME_NOT_READY",
    "K8S_ROUTING_NOT_READY", "K8S_RESOURCE_CONFLICT", "K8S_ACCESS_DENIED",
    "K8S_API_UNAVAILABLE", "K8S_RESPONSE_INVALID", "K8S_PROVISION_FAILED",
    "REPOSITORY_NOT_FOUND", "REPOSITORY_DISABLED",
    "RUNTIME_DECOMMISSIONED", "RUNTIME_DRAIN_PENDING", "RUNTIME_PURGE_PATH_INVALID",
    "REPOSITORY_NOT_DELETED", "K8S_VOLUME_RECLAIM_INVALID",
})


def status_key(value):
    return "runtime.provisioning." + value


def provisioning_status(db, value):
    row = db.get(ApplicationSetting, status_key(value))
    if not row:
        return None
    result = {key: row.value.get(key) for key in ("stage", "reasonCode", "attempt", "retryAt")}
    if result["reasonCode"] not in CODES:
        result["reasonCode"] = "K8S_PROVISION_FAILED"
    return result
