// Read-only GitHub issues and READMEs. Works on public repositories as is;
// github.toml shows how to add a token, which this script never sees. For
// GitHub Enterprise Server, set GITHUB_API_URL there.
const API = mcp.env.GITHUB_API_URL ?? "https://api.github.com";

const REPO = {
  type: "string",
  pattern: "^[A-Za-z0-9-]+/[A-Za-z0-9._-]+$",
  description: "owner/name",
};

async function github(path, accept = "application/vnd.github+json") {
  const response = await fetch(API + path, {
    headers: { accept, "x-github-api-version": "2022-11-28" },
  });
  if (response.ok) return response;
  if (response.status === 404) throw mcp.notFound(`GitHub has no ${path}, or the token cannot see it`);
  if (response.headers.get("x-ratelimit-remaining") === "0") {
    const reset = new Date(Number(response.headers.get("x-ratelimit-reset")) * 1000);
    throw mcp.internal(`GitHub rate limit reached, resets at ${reset.toISOString()}`);
  }
  throw mcp.internal(`GitHub answered ${response.status} for ${path}`);
}

const summary = (issue) => ({
  number: issue.number,
  title: issue.title,
  state: issue.state,
  author: issue.user?.login ?? "ghost",
  labels: issue.labels.map((label) => label.name),
  comments: issue.comments,
  updated: issue.updated_at,
  url: issue.html_url,
});

async function readIssue(repo, number) {
  const issue = await (await github(`/repos/${repo}/issues/${number}`)).json();
  const comments = issue.comments
    ? await (await github(`/repos/${repo}/issues/${number}/comments?per_page=50`)).json()
    : [];
  return {
    ...summary(issue),
    body: issue.body ?? "",
    discussion: comments.map((c) => ({ author: c.user?.login ?? "ghost", at: c.created_at, body: c.body })),
  };
}

function markdown(issue) {
  const head = `# #${issue.number} ${issue.title}\n\n${issue.state}, opened by ${issue.author}`;
  const labels = issue.labels.length ? `, labels: ${issue.labels.join(", ")}` : "";
  const discussion = issue.discussion.map((c) => `\n\n## ${c.author}, ${c.at}\n\n${c.body}`).join("");
  return `${head}${labels}\n\n${issue.body}${discussion}`;
}

const readOnly = { readOnly: true, idempotent: true, openWorld: true };

mcp.tool("search_issues", {
  title: "Search issues",
  description: "Search a repository's issues, most recently updated first",
  inputSchema: {
    type: "object",
    properties: {
      repo: REPO,
      query: { type: "string", description: "Words to find, in GitHub search syntax" },
      state: { type: "string", enum: ["open", "closed", "all"], default: "open" },
      limit: { type: "integer", minimum: 1, maximum: 50, default: 10 },
    },
    required: ["repo"],
  },
  annotations: readOnly,
}, async ({ repo, query = "", state = "open", limit = 10 }) => {
  const terms = [query, `repo:${repo}`, "is:issue", state === "all" ? "" : `state:${state}`];
  const q = encodeURIComponent(terms.filter(Boolean).join(" "));
  const found = await (await github(`/search/issues?q=${q}&sort=updated&per_page=${limit}`)).json();
  return { total: found.total_count, issues: found.items.map(summary) };
});

mcp.tool("get_issue", {
  title: "Read an issue",
  description: "Read one issue with its first 50 comments",
  inputSchema: {
    type: "object",
    properties: { repo: REPO, number: { type: "integer", minimum: 1 } },
    required: ["repo", "number"],
  },
  annotations: readOnly,
}, ({ repo, number }) => readIssue(repo, number));

mcp.template("github://{owner}/{name}/readme", {
  name: "readme",
  description: "A repository's README",
  mimeType: "text/markdown",
}, async (_uri, { owner, name }) =>
  (await github(`/repos/${owner}/${name}/readme`, "application/vnd.github.raw+json")).text());

mcp.template("github://{owner}/{name}/issues/{number}", {
  name: "issue",
  description: "An issue and its first 50 comments",
  mimeType: "text/markdown",
}, async (_uri, { owner, name, number }) => {
  if (!/^[1-9]\d*$/.test(number)) throw mcp.invalidParams(`issue number ${number} is not a number`);
  return markdown(await readIssue(`${owner}/${name}`, number));
});

mcp.prompt("triage", {
  title: "Triage an issue",
  description: "Ask for a priority, labels and a next step for one issue",
  arguments: [
    { name: "repo", description: "owner/name", required: true },
    { name: "number", description: "Issue number", required: true },
  ],
}, async ({ repo, number }) => {
  const issue = markdown(await readIssue(repo, number));
  return `Triage this issue from ${repo}. Give a priority, labels, and the next step.\n\n${issue}`;
});
