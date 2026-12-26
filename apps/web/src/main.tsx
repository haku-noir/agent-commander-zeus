import { createRoot } from "react-dom/client";

import { App } from "./desk/App";
import "./desk/desk.css";
import "./markdown.css";
import { start } from "./desk/live";

void start();
createRoot(document.getElementById("root")!).render(<App />);
