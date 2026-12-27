# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
# the static bundle is built once, on the build platform
FROM --platform=$BUILDPLATFORM node:22.22.2-alpine3.22 AS build
WORKDIR /src
COPY package*.json ./
RUN npm ci
COPY . .
# the image carries no e-mail addresses of the authorship notices
RUN sed -i -E '/(Created|Modified) by/s/ <[^<>@ ]+@[^<>@ ]+>//' index.html nginx.conf
RUN npm run build
# never ship source maps
RUN ! find dist -name '*.map' | grep -q .

FROM nginxinc/nginx-unprivileged:1.29.1-alpine3.22
USER root
RUN apk upgrade --no-cache
USER 101:101
# rendered at start by 15-local-resolvers.envsh + 20-envsubst-on-templates.sh into conf.d/default.conf
ENV NGINX_ENTRYPOINT_LOCAL_RESOLVERS=1 \
    NGINX_ENVSUBST_FILTER="^(NGINX_LOCAL_RESOLVERS|MANAGER_API_UPSTREAM)$" \
    MANAGER_API_UPSTREAM=http://manager-api:8081
COPY --from=build /src/nginx.conf /etc/nginx/templates/default.conf.template
COPY --from=build /src/dist /usr/share/nginx/html
EXPOSE 8080 8090