import { createRoot } from "react-dom/client";
import { App } from "./App";
import "./style.css";

if (navigator.userAgent.includes("Macintosh")) document.documentElement.classList.add("mac");
const root = document.getElementById("root");
if (root) createRoot(root).render(<App />);
