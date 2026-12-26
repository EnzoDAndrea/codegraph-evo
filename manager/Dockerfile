# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
FROM python:3.12-slim

ENV PYTHONDONTWRITEBYTECODE=1
ENV PYTHONUNBUFFERED=1
ENV PIP_NO_CACHE_DIR=1

RUN apt-get update && apt-get upgrade -y && \
  apt-get install -y --no-install-recommends git ca-certificates && \
  rm -rf /var/lib/apt/lists/*

RUN groupadd --gid 10001 codegraph && \
    useradd \
      --uid 10001 \
      --gid 10001 \
      --create-home \
      --home-dir /home/codegraph \
      --shell /usr/sbin/nologin \
      codegraph

WORKDIR /app

COPY requirements.txt .

RUN pip install --no-cache-dir --upgrade pip==26.2.1 && \
    pip install --no-cache-dir -r requirements.txt && \
    pip uninstall -y pip

COPY . /app/manager

# the project's Python ships as sourceless bytecode only (Alembic `sourceless = true`)
RUN python -m compileall -b -q /app/manager && \
    find /app/manager -name '*.py' -delete && \
    find /app/manager -name __pycache__ -prune -exec rm -rf {} + && \
    rm -f /app/manager/Dockerfile /app/manager/requirements*.txt

# /runtime-state is the Docker runtime controller's state volume (owned by 10001 on first mount)
RUN mkdir -p /projects /signals /telemetry /runtime-state /tmp/codegraph-manager /home/codegraph/.codegraph && \
    chown -R 10001:10001 \
      /runtime-state \
      /projects \
      /signals \
      /telemetry \
      /tmp/codegraph-manager \
  /home/codegraph \
      /app

USER 10001:10001

ENV PROJECTS_ROOT=/projects
ENV SIGNAL_DIR=/signals
ENV MANAGER_PORT=8081
ENV MAX_UPLOAD_SIZE_MB=2048
ENV MAX_EXTRACTED_SIZE_MB=4096
ENV PYTHONPATH=/app

EXPOSE 8081

CMD ["sh", "-ec", "alembic -c /app/manager/alembic.ini upgrade head && python -m manager.initialize && exec uvicorn manager.app:app --host 0.0.0.0 --port 8081 --workers 1 --no-access-log --no-proxy-headers"]
