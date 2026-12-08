#!/bin/sh
# Keep yt-dlp current (sites change often), but never fail to start over it.
"$PLT_YTDLP" -U || echo "yt-dlp update failed, continuing"
exec plulistentogether-server
