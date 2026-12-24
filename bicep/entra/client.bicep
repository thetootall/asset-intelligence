extension microsoftGraphV1
param prefix string
param client object
param ownerObjectIds array
param resourceAppId string
param resourceSpId string
param scopeId string
resource app 'Microsoft.Graph/applications@v1.0' = {
  uniqueName: '${prefix}-mcp-client-${client.name}'
  displayName: '${prefix} MCP client ${client.name}'
  signInAudience: 'AzureADMyOrg'
  owners: { relationships: ownerObjectIds }
  isFallbackPublicClient: client.kind == 'public'
  publicClient: { redirectUris: client.kind == 'public' ? client.redirectUris : [] }
  web: { redirectUris: client.kind == 'web' ? client.redirectUris : [] }
  requiredResourceAccess: [{ resourceAppId: resourceAppId, resourceAccess: [{ id: scopeId, type: 'Scope' }] }]
}
resource sp 'Microsoft.Graph/servicePrincipals@v1.0' = { appId: app.appId }
resource consent 'Microsoft.Graph/oauth2PermissionGrants@v1.0' = {
  clientId: sp.id
  resourceId: resourceSpId
  consentType: 'AllPrincipals'
  scope: 'mcp.read'
}
output clientId string = app.appId
output objectId string = app.id

