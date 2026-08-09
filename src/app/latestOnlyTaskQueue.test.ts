import { strict as assert } from "node:assert";
import { test } from "node:test";
import { LatestOnlyTaskQueue } from "./latestOnlyTaskQueue.ts";

function deferred(): { promise: Promise<void>; resolve: () => void } {
  let resolve!: () => void;
  const promise = new Promise<void>((done) => { resolve = done; });
  return { promise, resolve };
}

async function turn(): Promise<void> {
  await new Promise<void>((resolve) => { setTimeout(resolve, 0); });
}

test("runs one active task and only the latest queued state", async () => {
  const first = deferred();
  const seen: number[] = [];
  const queue = new LatestOnlyTaskQueue<number>(async (value) => {
    seen.push(value);
    if (value === 1) await first.promise;
    return true;
  });

  queue.enqueue({ key: "one", value: 1 });
  queue.enqueue({ key: "two", value: 2 });
  queue.enqueue({ key: "three", value: 3 });
  queue.enqueue({ key: "four", value: 4 });
  assert.deepEqual(seen, [1]);

  first.resolve();
  await turn();
  assert.deepEqual(seen, [1, 4]);
});

test("a rejected task cannot strand the latest pending state", async () => {
  const first = deferred();
  const seen: number[] = [];
  const originalConsoleError = console.error;
  console.error = () => {};
  try {
    const queue = new LatestOnlyTaskQueue<number>(async (value) => {
      seen.push(value);
      if (value === 1) {
        await first.promise;
        throw new Error("rejected");
      }
      return true;
    });
    queue.enqueue({ key: "one", value: 1 });
    queue.enqueue({ key: "latest", value: 2 });
    first.resolve();
    await turn();
    assert.deepEqual(seen, [1, 2]);
  } finally {
    console.error = originalConsoleError;
  }
});

test("dispose drops pending work", async () => {
  const first = deferred();
  const seen: number[] = [];
  const queue = new LatestOnlyTaskQueue<number>(async (value) => {
    seen.push(value);
    await first.promise;
    return true;
  });
  queue.enqueue({ key: "one", value: 1 });
  queue.enqueue({ key: "two", value: 2 });
  queue.dispose();
  first.resolve();
  await turn();
  assert.deepEqual(seen, [1]);
});

test("a failed active task does not swallow a same-key latest retry", async () => {
  const first = deferred();
  const seen: string[] = [];
  let attempt = 0;
  const queue = new LatestOnlyTaskQueue<string>(async (value) => {
    seen.push(value);
    attempt += 1;
    if (attempt === 1) {
      await first.promise;
      return false;
    }
    return true;
  });

  queue.enqueue({ key: "A", value: "A1" });
  queue.enqueue({ key: "B", value: "B" });
  queue.enqueue({ key: "A", value: "A2" });
  first.resolve();
  await turn();
  assert.deepEqual(seen, ["A1", "A2"]);
});
