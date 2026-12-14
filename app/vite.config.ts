import { readFileSync } from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";

import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";

/**
 * Адрес и токен резидента — тот же `daemon.json`, что читает оболочка Tauri.
 *
 * Нужно только dev-серверу: в собранном приложении endpoint приходит из Rust
 * (команда `endpoint`), а в браузере файл прочитать нельзя, поэтому dev-сервер
 * проксирует `/api` и сам подставляет заголовок с токеном.
 *
 * Читается один раз при старте dev-сервера: если резидент поднялся позже,
 * dev-сервер надо перезапустить.
 */
function defaultDataDir(): string {
  if (process.platform === "darwin") {
    return join(homedir(), "Library", "Application Support", "meet");
  }
  return join(process.env.LOCALAPPDATA ?? "", "meet");
}

function daemonEndpoint(): { port: number; token: string } | null {
  const dir = process.env.MEET_DATA_DIR || defaultDataDir();
  try {
    const raw = readFileSync(join(dir, "daemon.json"), "utf8");
    const data = JSON.parse(raw);
    return data?.port ? data : null;
  } catch {
    return null; // резидента нет — панель покажет это состояние сама
  }
}

const daemon = daemonEndpoint();

export default defineConfig({
  plugins: [react(), tailwindcss()],
  build: {
    target: ["chrome110", "safari17"], // WebView2 на Win10/11 и WKWebView на macOS 14+
    // Шрифты не встраиваем в CSS как data:-URI: CSP окна (tauri.conf.json) без
    // font-src берёт default-src 'self' и data: отвергает. Остальное — по умолчанию.
    assetsInlineLimit: (file: string) => (file.endsWith(".woff2") ? false : undefined),
    // Три страницы: окно приложения, плавающая панель ассистента (окно
    // `live` оболочки грузит live.html и в dev, и в сборке) и панель записи
    // под значком в строке меню macOS (окно `tray-panel`, tray.html).
    rollupOptions: { input: { main: "index.html", live: "live.html", tray: "tray.html" } },
  },
  // Вывод cargo не должен затираться очисткой экрана Vite.
  clearScreen: false,
  server: {
    port: 5173,
    strictPort: true,
    watch: {
      // IMPORTANT: не следить за src-tauri. Там cargo держит свои файлы
      // открытыми, и watcher Vite падает на них с EBUSY, роняя весь запуск.
      ignored: ["**/src-tauri/**"],
    },
    proxy: daemon
      ? {
          "/api": {
            target: `http://127.0.0.1:${daemon.port}`,
            changeOrigin: false,
            rewrite: (path: string) => path.replace(/^\/api/, ""),
            configure: (proxy: any) => {
              proxy.on("proxyReq", (proxyReq: any) => {
                proxyReq.setHeader("Authorization", `Bearer ${daemon.token}`);
              });
            },
          },
        }
      : undefined,
  },
});
