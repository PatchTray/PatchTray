const hook = process.env.DEPLOY_HOOK_URL;
if (!/^https:\/\/api\.cloudflare\.com\/client\/v4\/workers\/builds\/deploy_hooks\/[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(hook ?? "")) {
  throw new Error("DEPLOY_HOOK_URL is missing or is not a Cloudflare Workers Deploy Hook URL.");
}

for (let attempt = 1; attempt <= 12; attempt += 1) {
  const response = await fetch(hook, { method: "POST", redirect: "error" });
  let body;
  try {
    body = await response.json();
  } catch {
    throw new Error(`Cloudflare Deploy Hook returned non-JSON status ${response.status}.`);
  }
  if (!response.ok || body?.success !== true || !/^[0-9a-f-]{36}$/i.test(body?.result?.build_uuid ?? "")) {
    throw new Error(`Cloudflare Deploy Hook failed with status ${response.status}.`);
  }
  if (!body.result.already_exists) {
    console.log(`Cloudflare build ${body.result.build_uuid} was queued.`);
    process.exit(0);
  }
  if (attempt < 12) await new Promise((resolve) => setTimeout(resolve, 10_000));
}

throw new Error("Cloudflare kept deduplicating the requested build; no new build was queued.");
