import react from "@vitejs/plugin-react";
import { defineConfig, loadEnv } from "vite";

// 開発時は、API と WebSocket をローカル口のサーバーへ中継する。
// サーバーのポートを変えたときは、環境変数 ACZ_DEV_TARGET で指定する。
export default defineConfig(({ mode }) => {
  const env = loadEnv(mode, ".", "ACZ_");
  const target = env.ACZ_DEV_TARGET ?? "http://127.0.0.1:4420";
  return {
    plugins: [react()],
    server: {
      host: "127.0.0.1",
      proxy: {
        "/api": { target, changeOrigin: true },
        "/ws": { target, changeOrigin: true, ws: true },
      },
    },
    build: {
      outDir: "dist",
      sourcemap: false,
    },
  };
});
