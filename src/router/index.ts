import { createRouter, createWebHistory, RouteRecordRaw } from "vue-router";

const routes: RouteRecordRaw[] = [
  { path: "/", redirect: "/hosts" },
  {
    path: "/hosts",
    name: "hosts",
    component: () => import("../pages/HostsListPage.vue"),
  },
  {
    path: "/hosts/new",
    name: "host-new",
    component: () => import("../pages/HostFormPage.vue"),
  },
  {
    path: "/hosts/:id/edit",
    name: "host-edit",
    component: () => import("../pages/HostFormPage.vue"),
    props: true,
  },
  // Страница сервера: каркас со вкладками слева, вкладка — вложенный адрес.
  // Экраны, которые раньше открывались из меню «⋯», остались на своих адресах.
  {
    path: "/hosts/:id(\\d+)",
    component: () => import("../pages/HostHubPage.vue"),
    children: [
      { path: "", redirect: (to) => `/hosts/${to.params.id}/manage` },
      { path: "manage", name: "host-manage", component: () => import("../pages/hub/HostHubOverview.vue") },
      { path: "history", name: "host-history", component: () => import("../pages/hub/HostHubHistory.vue") },
      { path: "files", name: "host-files", component: () => import("../pages/hub/HostHubFiles.vue") },
      { path: "metrics", name: "host-metrics", component: () => import("../pages/HostMetricsPage.vue"), props: true },
      { path: "protect", name: "host-protect", component: () => import("../pages/HostProtectPage.vue"), props: true },
      { path: "audit", name: "host-audit", component: () => import("../pages/ServerAuditPage.vue"), props: true },
      { path: "attacks", name: "host-attacks", component: () => import("../pages/hub/HostHubAttacks.vue") },
      { path: "traces", name: "host-traces", component: () => import("../pages/hub/HostHubTraces.vue") },
      { path: "ci", name: "host-ci", component: () => import("../pages/HostCiPage.vue") },
      {
        path: "agent-queue",
        name: "host-agent-queue",
        component: () => import("../pages/HostAgentQueuePage.vue"),
        props: true,
      },
      { path: "forwards", name: "host-forwards", component: () => import("../pages/hub/HostHubForwards.vue") },
      { path: "agent", name: "host-agent", component: () => import("../pages/hub/HostHubAgent.vue") },
    ],
  },
  {
    path: "/snippets",
    name: "snippets",
    component: () => import("../pages/SnippetsListPage.vue"),
  },
  {
    path: "/sftp",
    name: "sftp",
    component: () => import("../pages/SftpPage.vue"),
  },
  {
    path: "/forwards",
    name: "forwards",
    component: () => import("../pages/PortForwardsPage.vue"),
  },
  {
    path: "/features",
    name: "features",
    component: () => import("../pages/FeaturesPage.vue"),
  },
  {
    path: "/recordings",
    name: "recordings",
    component: () => import("../pages/RecordingsPage.vue"),
  },
  {
    path: "/logs",
    name: "logs",
    component: () => import("../pages/LogsPage.vue"),
  },
  {
    path: "/known-hosts",
    name: "known-hosts",
    component: () => import("../pages/KnownHostsPage.vue"),
  },
  {
    path: "/settings",
    name: "settings",
    component: () => import("../pages/SettingsPage.vue"),
    // Журналы и известные ключи жили разделами настроек: прежние адреса ведут на новые экраны.
    beforeEnter: (to) => {
      if (to.query.section === "reports") return { path: "/logs" };
      if (to.query.section === "hosts") return { path: "/known-hosts" };
      return true;
    },
  },
  {
    path: "/identities",
    name: "identities",
    component: () => import("../pages/IdentitiesPage.vue"),
  },
  {
    path: "/identities/new",
    name: "identity-new",
    component: () => import("../pages/IdentityFormPage.vue"),
  },
  {
    path: "/identities/:id/edit",
    name: "identity-edit",
    component: () => import("../pages/IdentityFormPage.vue"),
    props: true,
  },
  { path: "/settings/identities", redirect: "/identities" },
  { path: "/settings/identities/new", redirect: "/identities/new" },
  { path: "/settings/identities/:id/edit", redirect: (to) => `/identities/${to.params.id}/edit` },
  { path: "/settings/known-hosts", redirect: "/known-hosts" },
];

export const router = createRouter({
  history: createWebHistory(),
  routes,
});
