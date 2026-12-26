# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
"""Complete database schema, created in one step from schema.sql."""
from datetime import datetime, timezone
import hashlib
import json
from pathlib import Path

from alembic import op
import sqlalchemy as sa

# The identifier of the last incremental revision: a database that already reached it needs no change.
revision = "0019_index_job_recompute"
down_revision = None
branch_labels = None
depends_on = None

SCHEMA = Path(__file__).resolve().parent.parent / "schema.sql"


def upgrade():
    lines = (line for line in SCHEMA.read_text(encoding="utf-8").splitlines() if not line.startswith("--"))
    for statement in "\n".join(lines).split(";\n"):
        if statement.strip(" ;\n"):
            op.get_bind().exec_driver_sql(statement)
    # The single row of the latest index target: no repository published yet
    fingerprint = hashlib.sha256(json.dumps([[], None], sort_keys=True, separators=(",", ":")).encode()).hexdigest()
    target = sa.table("index_latest_target", sa.column("slot"), sa.column("revision"),
                      sa.column("snapshots", sa.JSON()), sa.column("fingerprint"), sa.column("retry_count"),
                      sa.column("available_at", sa.DateTime(timezone=True)))
    op.bulk_insert(target, [dict(slot=1, revision=1, snapshots=[], fingerprint=fingerprint, retry_count=0,
                                 available_at=datetime.now(timezone.utc))])


def downgrade():
    raise RuntimeError("The initial schema cannot be downgraded: drop the database instead")
