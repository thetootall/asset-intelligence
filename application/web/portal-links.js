"use strict";
// Object IDs, never display names, determine the destination. These links open
// the signed-in user's Entra/Jira session; the app does not perform tenant writes.
window.EntraLinks = (() => {
  const uuid = value => typeof value === "string" && /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(value);
  function href(type, id, tenant, options = {}) {
    if (!uuid(id) || !uuid(tenant)) return null;
    const object = encodeURIComponent(id.toLowerCase());
    const routes = {
      application: `Microsoft_AAD_EnterpriseApps/ApplicationMenuBlade/~/Overview/appId/${object}`,
      app: `Microsoft_AAD_EnterpriseApps/ApplicationMenuBlade/~/Overview/appId/${object}`,
      group: `Microsoft_AAD_IAM/GroupDetailsMenuBlade/~/Overview/groupId/${object}`,
      user: `Microsoft_AAD_UsersAndTenants/UserProfileMenuBlade/~/overview/userId/${object}`,
      package: `Microsoft_Azure_ELMAdmin/EntitlementMenuBlade/~/overview/entitlementId/${object}`,
      provisioning: `Microsoft_AAD_EnterpriseApps/ApplicationMenuBlade/~/Provisioning/appId/${object}`,
    };
    return routes[type] ? `https://entra.microsoft.com/?tenantId=${encodeURIComponent(tenant.toLowerCase())}#view/${routes[type]}` : null;
  }
  function jira(key) {
    return typeof key === "string" && /^[A-Z][A-Z0-9_]*-[0-9]+$/.test(key) ? `https://datasite.atlassian.net/browse/${encodeURIComponent(key)}` : null;
  }
  return Object.freeze({ href, jira, uuid });
})();
