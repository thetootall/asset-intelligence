extension microsoftGraphV1
targetScope = 'resourceGroup'
@description('Same short prefix as the Azure stage. It forms the permanent unique name of each app and group.')
param prefix string
@description('Your name for the application. It appears on Entra apps, groups and consent screens.')
@minLength(1)
@maxLength(40)
param applicationName string = 'Collector'
@description('Public hostname for sign-in and MCP, under a domain verified in this tenant.')
param hostname string
param oidcIssuer string
@minLength(1)
param ownerObjectIds array
@minLength(1)
param administratorObjectIds array
param viewerObjectIds array = []
param editorObjectIds array = []
@description('Reviewed Graph/API application roles resolved from resource service principals by Resolve-Permissions.ps1.')
param collectionApis array = []
@description('Stable names and exact redirects for real MCP clients. kind is public or web.')
param mcpClients array = []
var namespace = 'software-asset-manager'
var roleNames = ['admin', 'editor', 'viewer']
var roleIds = [for role in roleNames: guid(tenant().tenantId, prefix, 'browser', role)]
resource groups 'Microsoft.Graph/groups@v1.0' = [for (role, i) in roleNames: {
  uniqueName: '${prefix}-collector-${role}'
  displayName: '${prefix} ${applicationName} ${role}'
  mailEnabled: false
  mailNickname: '${prefix}-collector-${role}'
  securityEnabled: true
  owners: { relationships: ownerObjectIds }
  members: { relationships: i == 0 ? administratorObjectIds : i == 1 ? editorObjectIds : viewerObjectIds }
}]
resource browser 'Microsoft.Graph/applications@v1.0' = {
  uniqueName: '${prefix}-collector-browser'
  displayName: '${prefix} ${applicationName} browser'
  signInAudience: 'AzureADMyOrg'
  owners: { relationships: ownerObjectIds }
  api: { requestedAccessTokenVersion: 2 }
  web: { redirectUris: ['https://${hostname}/oauth2/callback'] }
  appRoles: [for (role, i) in roleNames: {
    id: roleIds[i]
    allowedMemberTypes: ['User']
    displayName: '${applicationName} ${role}'
    description: 'Access ${applicationName} as ${role}'
    value: 'collector.${role}'
    isEnabled: true
  }]
}
resource browserSp 'Microsoft.Graph/servicePrincipals@v1.0' = {
  appId: browser.appId
  appRoleAssignmentRequired: true
}
resource browserAssignments 'Microsoft.Graph/appRoleAssignedTo@v1.0' = [for (role, i) in roleNames: {
  appRoleId: roleIds[i]
  principalId: groups[i].id
  resourceId: browserSp.id
}]
resource collector 'Microsoft.Graph/applications@v1.0' = {
  uniqueName: '${prefix}-collector-worker'
  displayName: '${prefix} ${applicationName} worker'
  signInAudience: 'AzureADMyOrg'
  owners: { relationships: ownerObjectIds }
  requiredResourceAccess: [for api in collectionApis: {
    resourceAppId: api.appId
    resourceAccess: map(api.roles, role => { id: role.id, type: 'Role' })
  }]
  resource workerFederation 'federatedIdentityCredentials@v1.0' = {
    name: 'aks-worker'
    issuer: oidcIssuer
    subject: 'system:serviceaccount:${namespace}:software-asset-manager-entra-collector'
    audiences: ['api://AzureADTokenExchange']
  }
}
resource collectorSp 'Microsoft.Graph/servicePrincipals@v1.0' = { appId: collector.appId }
var graphApi = first(filter(collectionApis, api => api.appId == '00000003-0000-0000-c000-000000000000'))
var resolverRoles = filter(graphApi.roles, role => contains(['User.Read.All','GroupMember.Read.All'], role.value))
resource resolver 'Microsoft.Graph/applications@v1.0' = {
  uniqueName: '${prefix}-collector-browser-directory'
  displayName: '${prefix} ${applicationName} browser directory'
  signInAudience: 'AzureADMyOrg'
  owners: { relationships: ownerObjectIds }
  requiredResourceAccess: [{
    resourceAppId: graphApi.appId
    resourceAccess: map(resolverRoles, role => { id: role.id, type: 'Role' })
  }]
  resource resolverFederation 'federatedIdentityCredentials@v1.0' = {
    name: 'aks-resolver'
    issuer: oidcIssuer
    subject: 'system:serviceaccount:${namespace}:collector-resolver'
    audiences: ['api://AzureADTokenExchange']
  }
}
resource resolverSp 'Microsoft.Graph/servicePrincipals@v1.0' = { appId: resolver.appId }
resource resolverGrants 'Microsoft.Graph/appRoleAssignedTo@v1.0' = [for role in resolverRoles: {
  principalId: resolverSp.id
  resourceId: graphApi.servicePrincipalId
  appRoleId: role.id
}]
var assignments = flatten(map(collectionApis, api => map(api.roles, role => { resourceId: api.servicePrincipalId, roleId: role.id })))
resource collectorGrants 'Microsoft.Graph/appRoleAssignedTo@v1.0' = [for grant in assignments: {
  principalId: collectorSp.id
  resourceId: grant.resourceId
  appRoleId: grant.roleId
}]
var mcpScopeId = guid(tenant().tenantId, prefix, 'mcp.read')
resource mcp 'Microsoft.Graph/applications@v1.0' = {
  uniqueName: '${prefix}-collector-mcp'
  displayName: '${prefix} ${applicationName} MCP'
  signInAudience: 'AzureADMyOrg'
  // Native MCP reads security-group object IDs from this resource's access token.
  // Browser role claims are separate; group-overage tokens still require acceptance testing.
  groupMembershipClaims: 'SecurityGroup'
  owners: { relationships: ownerObjectIds }
  // A verified custom hostname satisfies identifier-URI policy. Verify the domain in Entra first.
  identifierUris: ['https://${hostname}/mcp']
  api: {
    requestedAccessTokenVersion: 2
    oauth2PermissionScopes: [{
      id: mcpScopeId
      value: 'mcp.read'
      type: 'Admin'
      isEnabled: true
      adminConsentDisplayName: 'Use ${applicationName} MCP'
      adminConsentDescription: 'Use MCP with the signed-in user and existing application permissions.'
    }]
  }
}
resource mcpSp 'Microsoft.Graph/servicePrincipals@v1.0' = { appId: mcp.appId }
module clients 'client.bicep' = [for client in mcpClients: {
  name: 'mcp-${client.name}'
  params: { prefix: prefix, client: client, ownerObjectIds: ownerObjectIds, resourceAppId: mcp.appId, resourceSpId: mcpSp.id, scopeId: mcpScopeId }
}]
output accessGroups array = [for (role, i) in roleNames: { role: role, objectId: groups[i].id }]
output clientRegistrations array = [for (client, i) in mcpClients: { name: client.name, clientId: clients[i].outputs.clientId, objectId: clients[i].outputs.objectId }]
output identities object = {
  browserClientId: browser.appId
  browserObjectId: browser.id
  resolverClientId: resolver.appId
  collectorClientId: collector.appId
  collectorObjectId: collector.id
  collectorServicePrincipalId: collectorSp.id
  mcpClientId: mcp.appId
  mcpObjectId: mcp.id
  mcpAdminGroupId: groups[0].id
  mcpEditorGroupId: groups[1].id
  mcpViewerGroupId: groups[2].id
  mcpScope: 'https://${hostname}/mcp/mcp.read'
}

