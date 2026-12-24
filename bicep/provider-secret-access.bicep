// Optional, separately applied to the existing provider vault's resource group.
// Grants a collector worker app access to ONE existing secret; creates no credential.
targetScope = 'resourceGroup'
param vaultName string
param secretName string
@description('Object ID of the collector enterprise application, not its client/application ID.')
param collectorServicePrincipalId string
resource vault 'Microsoft.KeyVault/vaults@2023-07-01' existing = {
  name: vaultName
}
resource secret 'Microsoft.KeyVault/vaults/secrets@2023-07-01' existing = {
  parent: vault
  name: secretName
}
resource access 'Microsoft.Authorization/roleAssignments@2022-04-01' = {
  name: guid(secret.id, collectorServicePrincipalId, 'Key Vault Secrets User')
  scope: secret
  properties: {
    principalId: collectorServicePrincipalId
    principalType: 'ServicePrincipal'
    roleDefinitionId: subscriptionResourceId('Microsoft.Authorization/roleDefinitions', '4633458b-17de-408a-b874-0445c86b69e6')
  }
}
output grantedScope string = secret.id
