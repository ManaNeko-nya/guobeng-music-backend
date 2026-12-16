FROM alpine:3.20

RUN apk add --no-cache ca-certificates tzdata \
    && addgroup -S guobeng \
    && adduser -S -G guobeng guobeng \
    && mkdir -p /app/data \
    && chown -R guobeng:guobeng /app

WORKDIR /app
COPY dist/guobeng-music-server-linux-x86_64 /app/guobeng-music-server
RUN chmod 755 /app/guobeng-music-server

ENV MUSIC_SERVER_HOST=0.0.0.0 \
    MUSIC_SERVER_HOST_IPV6=:: \
    MUSIC_SERVER_PORT=8000

EXPOSE 8000
VOLUME ["/app/data"]
USER guobeng

# base-dir 必须固定到 /app：2.8.0 起配置与数据跟随二进制所在目录。
ENTRYPOINT ["/app/guobeng-music-server", "--base-dir", "/app"]
