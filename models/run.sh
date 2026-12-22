#!/bin/sh
# 使い方: run.sh <モデル> <設定> [並列数] [秒]
# 環境変数: TLA2TOOLS_JAR（必須）、JAVA（省くと java）、MEM（省くと 8g）
cd "$(dirname "$0")" || exit 1
m=$1; c=$2; w=${3:-3}; s=${4:-100}
: "${TLA2TOOLS_JAR:?tla2tools.jar の場所を指定してください}"
t="states/$c-tmp"; rm -rf "states/$c" "$t"; mkdir -p out "$t"
timeout "$s" "${JAVA:-java}" "-Djava.io.tmpdir=$t" -XX:+UseParallelGC "-Xmx${MEM:-8g}" -cp "$TLA2TOOLS_JAR" tlc2.TLC -workers "$w" -deadlock -metadir "states/$c" -config "$c.cfg" "$m.tla" > "out/$c.txt" 2>&1
r=$?; v=$(grep -m1 -oE 'Error: (Invariant|Action property|Temporal)[A-Za-z0-9 ]*|No error has been found' "out/$c.txt"); [ $r = 124 ] && v="時間切れ"
printf '%s | %s | %s\n' "$c" "${v:-読めない}" "$(grep -oE '[0-9]+ distinct states found, [0-9]+ states left' "out/$c.txt" | tail -1)"
rm -rf "states/$c" "$t"
