// The built-in parts and connectors. Numbers are ordinary starting points for
// one modest copy, there to be changed; descriptions are what the agent builds
// from, and name the usual products so a search finds them.
//
// The first 14 parts and 7 connectors lead the short list on the left, and
// older files were drawn with their numbers: add after them, do not reorder.

import type { ConnectorType, PartType, Setting } from "./model.ts";

const link = (id: string, name: string, category: string, color: string, sync: boolean, latency: number, description: string): ConnectorType => ({
  id, name, category, color, sync, latency, description,
});

export const CONNECTORS: ConnectorType[] = [
  link("http", "HTTP / REST", "Web", "#4f8cff", true, 5, "A request and its response over HTTP."),
  link("call", "Function call", "Local", "#9aa4b2", true, 0, "A direct call inside the same program."),
  link("sql", "SQL query", "Data", "#e0a030", true, 1, "Queries against a database."),
  link("kv", "Cache get/set", "Data", "#e05555", true, 1, "Key-value reads and writes."),
  link("llm", "LLM request", "AI", "#b07cff", true, 20, "A prompt sent to a language model, and its reply."),
  link("message", "Queue message", "Messaging", "#2fbf8f", false, 2, "A job put on a queue; the sender does not wait."),
  link("event", "Event (pub/sub)", "Messaging", "#23b5c9", false, 2, "An event published to whoever subscribes."),

  link("grpc", "gRPC call", "Web", "#5aa9e6", true, 2, "A typed call between services over HTTP/2, from a shared .proto file."),
  link("graphql", "GraphQL query", "Web", "#e36bb5", true, 8, "One request that names exactly the fields it wants."),
  link("ws", "WebSocket message", "Web", "#6f9bff", false, 3, "A message over a connection both sides keep open."),
  link("sse", "Server-sent events", "Web", "#7fb0ff", false, 3, "Updates streamed one way to a browser or app over HTTP."),
  link("webhook", "Webhook", "Web", "#8d8cf0", false, 50, "An HTTP call another system makes when something happens; signed, and may arrive twice."),
  link("signin", "Sign-in (OAuth)", "Web", "#c0a5ff", true, 50, "A sign-in or token check, as OAuth 2 and OpenID Connect do it."),
  link("file", "File transfer", "Web", "#c98a2e", true, 40, "A file uploaded or downloaded."),
  link("rtc", "Audio / video (WebRTC)", "Web", "#4cc3a5", false, 40, "Live sound or video between devices."),

  link("docs", "Document query", "Data", "#4fae62", true, 2, "Reads and writes of JSON documents, as in MongoDB."),
  link("search", "Search query", "Data", "#f0b429", true, 8, "Full-text search with filters and ranking."),
  link("vectors", "Vector search", "Data", "#c8902a", true, 5, "The nearest matches to an embedding."),
  link("graph", "Graph query", "Data", "#d06fa0", true, 4, "A walk over linked records, as in Cypher or Gremlin."),
  link("changes", "Change feed (CDC)", "Data", "#a3b04a", false, 20, "Every change to a database, passed on as it happens."),
  link("batch", "Batch load", "Data", "#8a7a5a", false, 500, "Many records moved together on a schedule (ETL)."),

  link("stream", "Event stream", "Messaging", "#1fa28a", false, 3, "Records added to an ordered log that readers can replay, as in Kafka."),
  link("mqtt", "MQTT message", "Messaging", "#3fb6a8", false, 10, "A small message to or from a device over a thin connection."),
  link("email", "Email", "Messaging", "#8fa3b8", false, 100, "An email sent over SMTP or a provider's API."),
  link("push", "Push notification", "Messaging", "#6fc2d0", false, 100, "A notification delivered to a phone or browser."),

  link("tool", "Tool call (MCP)", "AI", "#9a5cf0", true, 15, "A tool a model asks to use, with typed inputs, as in the Model Context Protocol."),
  link("command", "Run a command", "Local", "#8b93a0", true, 20, "Another program started on the same computer, and its output."),
  link("socket", "Raw socket (TCP)", "Local", "#7f8b99", true, 2, "Bytes over a plain network connection, in a protocol of your own."),
  link("telemetry", "Logs and metrics", "Operations", "#77808d", false, 1, "Logs, metrics and traces sent off without waiting."),
];

const part = (p: Pick<PartType, "id" | "name" | "color" | "category" | "description" | "capacity" | "latency" | "accepts"> & Partial<PartType>): PartType => ({
  errorRate: 0,
  replicas: 1,
  stateful: false,
  source: 0,
  ...p,
});
/** Shorthand for a part: its id, name, what one copy handles a second, ms per request, and what it takes. */
const of =
  (category: string, color: string, common: Partial<PartType> = {}) =>
  (id: string, name: string, capacity: number, latency: number, accepts: string[], description: string, own: Partial<PartType> = {}) =>
    part({ category, color, id, name, capacity, latency, accepts, description, ...common, ...own });

const choice = (key: string, label: string, ...options: string[]): Setting => ({ key, label, type: "choice", default: options[0], options });
const text = (key: string, label: string, def = ""): Setting => ({ key, label, type: "text", default: def });
const num = (key: string, label: string, def: number): Setting => ({ key, label, type: "number", default: String(def) });

const client = of("Clients", "#5b6b82");
const front = of("Frontend", "#4f8cff");
const net = of("Network", "#5a7fd6");
const back = of("Backend", "#3d7be0");
const msg = of("Messaging", "#2fbf8f");
const data = of("Data", "#e0a030", { stateful: true });
const ai = of("AI", "#b07cff");
const ext = of("External", "#7a8597", { errorRate: 0.01, hosted: true });
const ops = of("Operations", "#6b7683");

export const PARTS: PartType[] = [
  client("users", "Users", 0, 0, [], "People using the system from a browser or app.", { source: 50 }),
  client("schedule", "Scheduled job", 0, 0, [], "Work that starts on a timer (cron).", { source: 0.02 }),
  front("web", "Web front end", 2000, 10, ["http", "sse", "ws"], "The website or web app the users see."),
  net("lb", "Load balancer", 20000, 1, ["http", "grpc", "ws", "graphql", "socket"], "Spreads requests over the copies behind it.", { color: "#4f8cff" }),
  back("api", "API service", 200, 25, ["http", "call", "grpc", "graphql", "webhook", "signin", "file", "command"], "A backend service answering requests."),
  back("worker", "Background worker", 20, 300, ["message", "event", "call", "stream", "changes", "batch"], "Processes jobs from a queue or events.", { color: "#2fbf8f" }),
  msg("queue", "Queue", 5000, 2, ["message", "event", "webhook"], "Holds jobs until a worker takes them.", { stateful: true }),
  data("db", "Database", 800, 4, ["sql"], "Stores the system's data (SQL)."),
  data("cache", "Cache", 20000, 1, ["kv"], "Keeps hot data in memory (Redis-like).", { color: "#e05555" }),
  data("storage", "File storage", 1000, 30, ["http", "file"], "Stores files and uploads (S3-like).", { color: "#c98a2e" }),
  ai("llm", "LLM", 5, 3000, ["llm"], "A hosted language model.", { errorRate: 0.01, hosted: true }),
  ai("agent", "AI agent", 2, 500, ["http", "message", "call", "event", "ws"], "An LLM loop that plans and uses tools.", { color: "#9a5cf0" }),
  ai("vector", "Vector database", 300, 15, ["sql", "http", "vectors"], "Stores embeddings for search and retrieval.", { color: "#c8902a", stateful: true }),
  ext("external", "Third-party API", 50, 200, ["http", "webhook", "grpc", "graphql"], "A service someone else runs (payments, email…)."),

  client("mobile", "Mobile app", 0, 20, ["http", "call", "push", "sse", "ws", "rtc"], "An iOS or Android app on each person's own phone.", { settings: [choice("built_with", "Built with", "React Native", "Flutter", "Swift and Kotlin")] }),
  client("desktop", "Desktop app", 0, 10, ["http", "call", "command", "sse", "ws"], "An app installed on each person's own computer (Tauri, Electron).", { settings: [choice("built_with", "Built with", "Tauri", "Electron", ".NET")] }),
  client("cli", "Command-line tool", 0, 15, ["http", "call", "command"], "A program run from a terminal or a script."),
  client("extension", "Browser extension", 0, 10, ["http", "call", "sse", "ws"], "An add-on that runs inside the user's browser."),
  client("staff", "Staff", 0, 0, [], "People inside the company, using the admin side.", { source: 1 }),
  client("devices", "Devices (IoT)", 0, 0, [], "Sensors and machines that report on their own.", { source: 100 }),
  client("partner", "Partner system", 0, 0, ["webhook"], "Another company's system that calls yours.", { source: 5 }),

  front("ssr", "Server-rendered site", 300, 40, ["http", "sse"], "Pages built on the server for each visit (Next.js, Nuxt, SvelteKit).", { settings: [choice("framework", "Framework", "Next.js", "Nuxt", "SvelteKit", "Remix")] }),
  front("static", "Static site", 10000, 5, ["http"], "Ready-made pages with no server code (docs, blog, landing page)."),
  front("admin", "Admin dashboard", 500, 20, ["http", "sse", "ws"], "The screens staff use to run the business."),
  front("bff", "Backend for frontend", 400, 15, ["http", "graphql", "grpc"], "Gathers what one app's screens need from the services behind it."),

  net("gateway", "API gateway", 5000, 5, ["http", "grpc", "graphql", "ws", "webhook"], "One front door for every API: routing, keys and limits (Kong, AWS API Gateway).", { settings: [choice("product", "Product", "Kong", "AWS API Gateway", "Traefik", "Your own")] }),
  net("cdn", "CDN", 50000, 5, ["http", "file"], "Copies of pages and files kept close to users (Cloudflare, CloudFront).", { hosted: true, settings: [choice("provider", "Provider", "Cloudflare", "CloudFront", "Fastly")] }),
  net("proxy", "Reverse proxy", 10000, 2, ["http", "ws", "grpc"], "Passes requests on and handles HTTPS (Nginx, Caddy)."),
  net("limiter", "Rate limiter", 20000, 1, ["http", "call", "grpc"], "Turns away callers that ask too often."),
  net("waf", "Firewall (WAF)", 20000, 2, ["http"], "Blocks attacks and bad bots before they reach the system."),

  back("function", "Serverless function", 100, 60, ["http", "event", "message", "webhook", "stream", "file"], "Code that runs only when called, with nothing to keep running (AWS Lambda, Cloudflare Workers)."),
  back("graphql-api", "GraphQL server", 200, 30, ["graphql", "http"], "One typed schema over the data and services behind it (Apollo)."),
  back("realtime", "Real-time server", 2000, 5, ["ws", "event", "call", "http"], "Keeps connections open and pushes live updates (chat, presence)."),
  back("auth", "Sign-in service", 300, 30, ["signin", "http", "call", "grpc"], "Signs people in and checks who may do what."),
  back("workflow", "Workflow engine", 100, 50, ["http", "message", "event", "call"], "Runs long, many-step work and picks up where it stopped (Temporal, Airflow).", { stateful: true, settings: [choice("engine", "Engine", "Temporal", "Airflow", "Your own")] }),
  back("notifier", "Notification service", 100, 40, ["message", "event", "http", "call"], "Decides who hears about what, and sends it by email, text or push."),
  back("media", "Media processor", 2, 4000, ["message", "event", "file"], "Resizes images and converts audio and video (FFmpeg)."),
  back("webhooks", "Webhook receiver", 500, 10, ["webhook", "http"], "Takes calls from other systems, checks their signature, and queues the work."),
  back("scraper", "Web crawler", 5, 1500, ["message", "event", "call"], "Fetches pages and pulls the data out of them."),
  back("reports", "Report generator", 2, 3000, ["message", "http", "event"], "Makes PDFs, spreadsheets and exports."),
  back("payments-service", "Billing service", 100, 50, ["http", "call", "grpc", "webhook", "message"], "Plans, invoices and charges, and what each customer has paid for."),
  back("plugin-host", "Plugin host", 50, 40, ["call", "http", "command", "event"], "Runs other people's extensions kept apart from the rest."),

  msg("event-stream", "Event stream", 20000, 4, ["stream", "event", "changes", "mqtt"], "An ordered log of events many readers can replay (Kafka, Redpanda, Kinesis).", { stateful: true, settings: [choice("product", "Product", "Kafka", "Redpanda", "Kinesis", "Redis Streams"), num("partitions", "Partitions", 6)] }),
  msg("topic", "Pub/sub topic", 10000, 3, ["event", "message", "webhook"], "Sends each event to every subscriber (SNS, Google Pub/Sub, NATS).", { stateful: true, settings: [choice("product", "Product", "NATS", "SNS", "Google Pub/Sub", "Redis")] }),
  msg("dead-letters", "Dead-letter queue", 1000, 2, ["message", "event"], "Keeps jobs that failed too often, for someone to look at.", { stateful: true }),
  msg("mqtt-broker", "MQTT broker", 10000, 2, ["mqtt"], "Passes messages between devices and the system (Mosquitto, EMQX).", { stateful: true }),

  data("docdb", "Document database", 1000, 5, ["docs"], "Stores JSON documents (MongoDB, Firestore).", { color: "#4fae62", settings: [choice("engine", "Engine", "MongoDB", "Firestore", "CouchDB")] }),
  data("kvstore", "Key-value database", 5000, 3, ["kv"], "Lasting data looked up by key, at any size (DynamoDB, Cassandra).", { settings: [choice("engine", "Engine", "DynamoDB", "Cassandra", "ScyllaDB")] }),
  data("embedded", "Embedded database", 2000, 1, ["sql", "call"], "A database in a file inside the app itself (SQLite, DuckDB).", { settings: [choice("engine", "Engine", "SQLite", "DuckDB")] }),
  data("replica", "Read replica", 800, 4, ["sql"], "A copy of the database that takes the reads; a moment behind the original."),
  data("graphdb", "Graph database", 300, 10, ["graph"], "Stores things and how they are linked (Neo4j).", { color: "#d06fa0", settings: [choice("engine", "Engine", "Neo4j", "Memgraph", "Neptune")] }),
  data("timeseries", "Time-series database", 5000, 3, ["sql", "mqtt", "telemetry"], "Readings over time, kept small and fast to chart (TimescaleDB, InfluxDB).", { settings: [choice("engine", "Engine", "TimescaleDB", "InfluxDB", "ClickHouse")] }),
  data("search-index", "Search index", 500, 15, ["search", "http", "changes"], "Full-text search with filters and ranking (Elasticsearch, Meilisearch).", { color: "#f0b429", settings: [choice("engine", "Engine", "Elasticsearch", "OpenSearch", "Meilisearch", "Typesense")] }),
  data("warehouse", "Data warehouse", 10, 2000, ["sql", "batch", "stream"], "Years of data for reports and analysis (BigQuery, Snowflake).", { settings: [choice("product", "Product", "BigQuery", "Snowflake", "Redshift", "ClickHouse")] }),
  data("pipeline", "Data pipeline", 50, 200, ["batch", "stream", "changes", "event"], "Cleans data and moves it from one store to another (ETL, dbt, Spark).", { stateful: false }),

  ai("embedder", "Embedding model", 50, 80, ["call", "http", "message"], "Turns text into the numbers a vector search compares.", { color: "#e0c040", settings: [text("model", "Model")] }),
  ai("retriever", "Retriever (RAG)", 100, 40, ["call", "http", "tool"], "Finds the passages a model needs before it answers."),
  ai("reranker", "Reranker", 30, 120, ["call", "http"], "Puts search results in order of how well they answer.", { settings: [num("top_k", "Keep the top", 5)] }),
  ai("chunker", "Document splitter", 20, 150, ["message", "file", "call", "event"], "Reads files and cuts them into passages to index."),
  ai("local-model", "Local model", 2, 2500, ["llm"], "A language model on your own machines (Ollama, vLLM, llama.cpp).", { hosted: false, settings: [choice("runs_on", "Runs on", "Ollama", "vLLM", "llama.cpp"), text("model", "Model")] }),
  ai("router", "Model router", 500, 10, ["llm"], "Picks a model for each request and falls back when one fails.", { hosted: false }),
  ai("tools", "Tool server (MCP)", 50, 100, ["tool"], "Gives models tools to use, over the Model Context Protocol."),
  ai("guardrail", "Guardrail", 50, 100, ["call", "http"], "Checks what goes into and comes out of a model for unsafe or private content."),
  ai("memory", "Agent memory", 200, 20, ["call", "tool", "http"], "What an agent remembers between conversations.", { stateful: true }),
  ai("speech-to-text", "Speech to text", 5, 1500, ["http", "file", "rtc"], "Turns sound into text (Whisper).", { hosted: true, errorRate: 0.01 }),
  ai("text-to-speech", "Text to speech", 10, 800, ["http", "call"], "Reads text out loud.", { hosted: true, errorRate: 0.01 }),
  ai("image-model", "Image model", 1, 8000, ["http", "message"], "Makes or edits images from a description.", { hosted: true, errorRate: 0.02 }),
  ai("vision", "Document reader (OCR)", 5, 1200, ["http", "file", "message"], "Reads text and tables out of scans and photos."),
  ai("evals", "Evaluations", 2, 3000, ["message", "event", "call", "batch"], "Scores a model's answers so a change that makes them worse is noticed."),
  ai("approval", "Human approval", 1, 5, ["message", "event"], "Holds an action until a person says yes.", { stateful: true, color: "#9a5cf0" }),

  ext("payments", "Payment provider", 50, 400, ["http"], "Takes card payments (Stripe, Adyen, PayPal).", { settings: [choice("provider", "Provider", "Stripe", "Adyen", "PayPal")] }),
  ext("email-provider", "Email provider", 50, 200, ["email", "http"], "Delivers email (Resend, SendGrid, Amazon SES).", { settings: [choice("provider", "Provider", "Resend", "SendGrid", "Amazon SES")] }),
  ext("sms", "Text message provider", 20, 300, ["http"], "Sends text messages and calls (Twilio).", { settings: [choice("provider", "Provider", "Twilio", "Vonage", "MessageBird")] }),
  ext("push-provider", "Push provider", 200, 150, ["push", "http"], "Delivers notifications to phones and browsers (Firebase, APNs)."),
  ext("identity", "Identity provider", 100, 150, ["signin", "http"], "Signs people in with an account they already have (Google, Auth0, Okta).", { settings: [choice("provider", "Provider", "Google", "Auth0", "Okta", "Clerk")] }),
  ext("maps", "Maps and places", 100, 150, ["http"], "Addresses, routes and map tiles (Google Maps, Mapbox)."),
  ext("code-host", "Code host", 20, 250, ["http", "webhook"], "Repositories, issues and pull requests (GitHub, GitLab)."),

  ops("logs", "Logs", 10000, 2, ["telemetry"], "Collects what every part writes down, to search later (Loki, Datadog)."),
  ops("monitoring", "Monitoring", 10000, 2, ["telemetry"], "Charts how each part is doing and raises alerts (Prometheus, Grafana)."),
  ops("secrets", "Secrets vault", 500, 10, ["http", "call"], "Keeps keys and passwords out of the code (Vault, AWS Secrets Manager)."),
  ops("flags", "Feature flags", 5000, 2, ["http", "call", "sse"], "Turns features on for some people without a new release."),
  ops("audit", "Audit log", 2000, 4, ["event", "message", "telemetry"], "A record of who did what that cannot be changed."),
];
