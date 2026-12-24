param oidcIssuer string
param runtimeIdentityName string
param bootstrapIdentityName string
resource runtime 'Microsoft.ManagedIdentity/userAssignedIdentities@2023-01-31' existing = { name: runtimeIdentityName }
resource bootstrap 'Microsoft.ManagedIdentity/userAssignedIdentities@2023-01-31' existing = { name: bootstrapIdentityName }
resource runtimeFics 'Microsoft.ManagedIdentity/userAssignedIdentities/federatedIdentityCredentials@2023-01-31' = [for sa in ['software-asset-manager','software-asset-manager-service','collector-gateway','collector-oauth']: {
  parent: runtime
  name: sa
  properties: { issuer: oidcIssuer, subject: 'system:serviceaccount:software-asset-manager:${sa}', audiences: ['api://AzureADTokenExchange'] }
}]
resource bootstrapFic 'Microsoft.ManagedIdentity/userAssignedIdentities/federatedIdentityCredentials@2023-01-31' = {
  parent: bootstrap
  name: 'collector-bootstrap'
  properties: { issuer: oidcIssuer, subject: 'system:serviceaccount:software-asset-manager:collector-bootstrap', audiences: ['api://AzureADTokenExchange'] }
}

