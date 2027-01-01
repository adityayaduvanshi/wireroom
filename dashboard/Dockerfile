# Wireroom test dashboard: static Vite build served by nginx, which also proxies the API so the
# browser talks to one origin (REST, SSE and WebSocket under /v1).
FROM node:26-alpine AS build
WORKDIR /app
COPY package.json package-lock.json ./
RUN npm ci --no-audit --no-fund
COPY . .
ARG VITE_API_URL=""
ARG VITE_WS_URL=""
ARG VITE_MAP_STYLE_URL=""
ARG VITE_MAP_STYLE_URL_LIGHT=""
ARG VITE_SITE_URL=""
ENV VITE_API_URL=$VITE_API_URL VITE_WS_URL=$VITE_WS_URL \
    VITE_MAP_STYLE_URL=$VITE_MAP_STYLE_URL VITE_MAP_STYLE_URL_LIGHT=$VITE_MAP_STYLE_URL_LIGHT \
    VITE_SITE_URL=$VITE_SITE_URL
RUN npx vite build

FROM nginx:1.30.9-alpine-slim
ENV WIREROOM_GATEWAY_UPSTREAM=gateway:8080 WIREROOM_DNS_RESOLVER=127.0.0.11
COPY nginx.conf.template /etc/nginx/templates/default.conf.template
COPY --from=build /app/dist /usr/share/nginx/html
EXPOSE 80
HEALTHCHECK --interval=15s --timeout=3s --retries=3 CMD wget -q -O /dev/null http://127.0.0.1/healthz || exit 1
