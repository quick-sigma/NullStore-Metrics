// Carga de ingesta (k6) — issue #11. No corre en scripts/test.sh.
//
//   k6 run bench/ingest.js
//   METRICS_URL=http://127.0.0.1:3200 SITE_KEY=test-site-key k6 run bench/ingest.js
//
// Objetivo: sostener 600 eventos/s (60 lotes/s de 10) durante 90 s sin
// perder ni uno (accepted == enviados, checks al 100 %) y p95 < 500 ms.
// Cada iteración es UN POST /v1/collect con 10 eventos page_view.
import http from "k6/http";
import { check } from "k6";

export const options = {
  scenarios: {
    ingest: {
      executor: "constant-arrival-rate",
      rate: 60,
      timeUnit: "1s",
      duration: "90s",
      preAllocatedVUs: 30,
      maxVUs: 100,
    },
  },
  thresholds: {
    checks: ["rate==1.00"],
    http_req_failed: ["rate==0"],
    http_req_duration: ["p(95)<500"],
  },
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
      // Cada VU simula un cliente distinto para el rate-limit por IP.
      "X-Forwarded-For": "10.0.0." + __VU,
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
