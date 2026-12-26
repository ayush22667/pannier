import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";

// In development the app runs on Vite's port and the API on 8080. Proxying keeps every
// request same-origin, exactly as in production, where the service serves this build itself.
const API = process.env.PANNIER_API ?? "http://localhost:8080";

export default defineConfig({
  plugins: [react()],
  server: {
    proxy: {
      "/api": { target: API, changeOrigin: true },
    },
  },
});
