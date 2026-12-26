// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

export default defineConfig({
  plugins: [react()],
  server: {
    proxy: {
      "/api": { target: process.env.CODEGRAPH_DEV_API_URL ?? "http://127.0.0.1:18081" },
    },
  },
});