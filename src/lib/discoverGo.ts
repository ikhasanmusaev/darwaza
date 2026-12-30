import type { Router } from "vue-router";
import { useSessionsStore } from "../stores/sessions";
import { applySpot, markSeen, requestSpot, type Feature } from "./discover";

/**
 * Открыть место, где живёт возможность, и подсветить его. Открытый терминал
 * уступает место: иначе экран открылся бы под ним и человек ничего не увидел.
 */
export function goToFeature(router: Router, feature: Feature) {
  markSeen(feature.id);
  useSessionsStore().setActive(null);
  requestSpot(feature.spot);
  void router.push(feature.to).then(applySpot);
}

/** «Где найти» словами: названия — как на экране. */
type Translate = (key: string, named?: Record<string, unknown>) => string;

/** Названия разделов настроек — те же ключи, что на самом экране. */
const SECTION_TITLE: Record<string, string> = {
  account: "settings.sectionAccount",
  terminal: "settings.terminal",
  ssh: "settings.ssh",
  appearance: "settings.appearance",
  security: "settings.sectionSecurity",
  about: "settings.about",
};

export function featureWhere(t: Translate, feature: Feature): string {
  if (feature.hostTab) return t("discover.whereHostTab", { tab: t(`hostHub.tab.${feature.hostTab}`) });
  if (feature.section) return t("discover.whereSettings", { section: t(SECTION_TITLE[feature.section] ?? "settings.about") });
  return t(`discover.items.${feature.id}.where`);
}
