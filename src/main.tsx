import { getCurrentWindow } from "@tauri-apps/api/window";
import { createRoot } from "react-dom/client";
import { App } from "./App";
import { Question } from "./Question";
import "./style.css";

if (navigator.userAgent.includes("Macintosh")) document.documentElement.classList.add("mac");
const root = document.getElementById("root");
if (root) createRoot(root).render(getCurrentWindow().label === "ask" ? <Question /> : <App />);
