# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
"""scoped admission and binding around a single-repo native engine."""
import copy

from query_generations import GenerationError, identifier, read_json


def validate_request(request, repository):
    if repository is None:
        return
    identifier(repository)
    if (request.get("schemaVersion") != 2 or request.get("scope") != "repository"
            or request.get("repositoryId") != repository
            or type(request.get("fencingEpoch")) is not int or not 1 <= request["fencingEpoch"] <= 2**63-1
            or type(request.get("targetRevision")) is not int or not 1 <= request["targetRevision"] <= 2**63-1
            or len(request.get("snapshots", [])) != 1
            or request["snapshots"][0].get("repositoryId") != repository):
        raise GenerationError("REPOSITORY_SCOPE_CONFLICT")


def native_request(request):
    value = copy.deepcopy(request)
    for key in ("schemaVersion", "repositoryId", "fencingEpoch"):
        value.pop(key, None)
    value["scope"] = "global"
    return value


def check_fence(control, request, repository):
    validate_request(request, repository)
    if repository:
        fence = read_json(control / "fence.json")
        if fence != dict(repositoryId=repository, fencingEpoch=request["fencingEpoch"],
                         operationId=request["operationId"], targetRevision=request["targetRevision"]):
            raise GenerationError("INDEX_LEASE_EXPIRED")


def bind_journal(journal, request, generation=None):
    if request.get("scope") != "repository":
        return journal
    value = copy.deepcopy(journal)
    fields = {key: request[key] for key in ("schemaVersion", "repositoryId", "fencingEpoch", "targetRevision")}
    value.update(fields, scope="repository")
    if isinstance(value.get("ack"), dict):
        value["ack"].update(fields, scope="repository", servedGeneration=generation)
    return value
