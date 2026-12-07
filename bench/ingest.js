// Carga de ingesta (k6) — issue #11. No corre en scripts/test.sh.
//
//   k6 run bench/ingest.js
//   METRICS_URL=http://127.0.0.1:3200 SITE_KEY=test-site-key k6 run bench/ingest.js
//
// Objetivo inicial: 500 eventos/s sostenidos sin pérdida (accepted ==
// enviados), p95 del POST /v1/collect en el informe de k6.
import http from "k6/http";
import { check } from "k6";

export const options = {
  stages: [
    { duration: "30s", target: 50 },
    { duration: "1m", target: 100 },
    { duration: "30s", target: 0 },
  ],
};

const BASE = __ENV.METRICS_URL || "http://127.0.0.1:3200";
const SITE_KEY = __ENV.SITE_KEY || "test-site-key";

function makeEvent(i) {
  return {
    event_id: "k6-" + __VU + "-" + __ITER + "-" + i,
    name: "page_view",
    occurred_at: new Date().toISOString(),
    session_id: "k6-session-" + __VU,
    anonymous_id: "k6-anon-" + __VU,
    consent: "granted",
    page_type: "landing",
    props: {},
  };
}

export default function () {
  const events = Array.from({ length: 10 }, (_, i) => makeEvent(i));
  const res = http.post(BASE + "/v1/collect", JSON.stringify(events), {
    headers: {
      "Content-Type": "application/json",
      "X-Site-Key": SITE_KEY,
      Origin: "https://tienda.test",
    },
  });
  check(res, {
    "status 202": (r) => r.status === 202,
    "accepted == 10": (r) => {
      try {
        return r.json().accepted === 10;
      } catch {
        return false;
      }
    },
  });
}
