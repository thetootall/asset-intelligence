param prefix string
param databaseServerName string
param runtimeVaultResourceName string
param bootstrapVaultResourceName string
param location string
param tags object
param vnetId string
param databaseSubnetId string
param privateEndpointSubnetId string
param identityTenantId string
param credentialOperatorObjectIds array
param operatorCidrs array
@secure()
param databaseAdminPassword string
@secure()
param runtimeDatabasePassword string
param databaseSku string
param databaseStorageGb int

var vaultNames = [runtimeVaultResourceName, bootstrapVaultResourceName]
resource pgDns 'Microsoft.Network/privateDnsZones@2024-06-01' = {
  name: '${prefix}.postgres.database.azure.com'
  location: 'global'
}
resource pgLink 'Microsoft.Network/privateDnsZones/virtualNetworkLinks@2024-06-01' = {
  parent: pgDns
  name: 'nodes'
  location: 'global'
  properties: { virtualNetwork: { id: vnetId }, registrationEnabled: false }
}
resource postgres 'Microsoft.DBforPostgreSQL/flexibleServers@2024-08-01' = {
  name: databaseServerName
  location: location
  tags: tags
  sku: { name: databaseSku, tier: 'GeneralPurpose' }
  properties: {
    version: '16'
    administratorLogin: 'sam_bootstrap_admin'
    administratorLoginPassword: databaseAdminPassword
    authConfig: { passwordAuth: 'Enabled', activeDirectoryAuth: 'Disabled' }
    storage: { storageSizeGB: databaseStorageGb }
    backup: { backupRetentionDays: 14, geoRedundantBackup: 'Disabled' }
    network: { delegatedSubnetResourceId: databaseSubnetId, privateDnsZoneArmResourceId: pgDns.id, publicNetworkAccess: 'Disabled' }
    highAvailability: { mode: 'Disabled' }
  }
  dependsOn: [pgLink]
}
resource database 'Microsoft.DBforPostgreSQL/flexibleServers/databases@2024-08-01' = {
  parent: postgres
  name: 'software_asset_manager'
  properties: { charset: 'UTF8', collation: 'en_US.utf8' }
}
resource runtimeIdentity 'Microsoft.ManagedIdentity/userAssignedIdentities@2023-01-31' = {
  name: '${prefix}-runtime-secrets'
  location: location
  tags: tags
}
resource bootstrapIdentity 'Microsoft.ManagedIdentity/userAssignedIdentities@2023-01-31' = {
  name: '${prefix}-bootstrap-secrets'
  location: location
  tags: tags
}
resource vaults 'Microsoft.KeyVault/vaults@2023-07-01' = [for vaultName in vaultNames: {
  name: vaultName
  location: location
  tags: tags
  properties: {
    tenantId: identityTenantId
    sku: { family: 'A', name: 'standard' }
    enableRbacAuthorization: true
    enableSoftDelete: true
    enablePurgeProtection: true
    softDeleteRetentionInDays: 90
    publicNetworkAccess: 'Enabled'
    networkAcls: { defaultAction: 'Deny', bypass: 'AzureServices', ipRules: [for cidr in operatorCidrs: { value: cidr }] }
  }
}]
resource vaultDns 'Microsoft.Network/privateDnsZones@2024-06-01' = {
  name: 'privatelink.vaultcore.azure.net'
  location: 'global'
}
resource vaultLink 'Microsoft.Network/privateDnsZones/virtualNetworkLinks@2024-06-01' = {
  parent: vaultDns
  name: 'nodes'
  location: 'global'
  properties: { virtualNetwork: { id: vnetId }, registrationEnabled: false }
}
resource endpoints 'Microsoft.Network/privateEndpoints@2024-05-01' = [for (purpose, i) in ['run', 'boot']: {
  name: '${prefix}-${purpose}-vault'
  location: location
  properties: {
    subnet: { id: privateEndpointSubnetId }
    privateLinkServiceConnections: [{
      name: 'vault'
      properties: { privateLinkServiceId: vaults[i].id, groupIds: ['vault'] }
    }]
  }
}]
resource endpointDns 'Microsoft.Network/privateEndpoints/privateDnsZoneGroups@2024-05-01' = [for (purpose, i) in ['run', 'boot']: {
  name: '${endpoints[i].name}/default'
  properties: { privateDnsZoneConfigs: [{ name: 'vault', properties: { privateDnsZoneId: vaultDns.id } }] }
}]
resource runtimeRead 'Microsoft.Authorization/roleAssignments@2022-04-01' = {
  name: guid(vaults[0].id, runtimeIdentity.id, 'secrets-user')
  scope: vaults[0]
  properties: { principalId: runtimeIdentity.properties.principalId, principalType: 'ServicePrincipal', roleDefinitionId: subscriptionResourceId('Microsoft.Authorization/roleDefinitions','4633458b-17de-408a-b874-0445c86b69e6') }
}
resource operatorRuntimeRoles 'Microsoft.Authorization/roleAssignments@2022-04-01' = [for operatorId in credentialOperatorObjectIds: {
  name: guid(vaults[0].id, operatorId, 'secrets-officer')
  scope: vaults[0]
  properties: { principalId: operatorId, principalType: 'User', roleDefinitionId: subscriptionResourceId('Microsoft.Authorization/roleDefinitions','b86a8fe4-44ce-4948-aee5-eccb2c155cd7') }
}]
resource operatorBootstrapRoles 'Microsoft.Authorization/roleAssignments@2022-04-01' = [for operatorId in credentialOperatorObjectIds: {
  name: guid(vaults[1].id, operatorId, 'secrets-officer')
  scope: vaults[1]
  properties: { principalId: operatorId, principalType: 'User', roleDefinitionId: subscriptionResourceId('Microsoft.Authorization/roleDefinitions','b86a8fe4-44ce-4948-aee5-eccb2c155cd7') }
}]
resource bootstrapRead 'Microsoft.Authorization/roleAssignments@2022-04-01' = {
  name: guid(vaults[1].id, bootstrapIdentity.id, 'secrets-user')
  scope: vaults[1]
  properties: { principalId: bootstrapIdentity.properties.principalId, principalType: 'ServicePrincipal', roleDefinitionId: subscriptionResourceId('Microsoft.Authorization/roleDefinitions','4633458b-17de-408a-b874-0445c86b69e6') }
}
resource runtimeUrl 'Microsoft.KeyVault/vaults/secrets@2023-07-01' = {
  parent: vaults[0]
  name: 'database-url'
  properties: { value: 'postgresql://software_asset_manager_app:${uriComponent(runtimeDatabasePassword)}@${postgres.properties.fullyQualifiedDomainName}:5432/software_asset_manager?sslmode=verify-full&sslrootcert=/etc/ssl/certs/ca-certificates.crt' }
}
resource ownerPassword 'Microsoft.KeyVault/vaults/secrets@2023-07-01' = {
  parent: vaults[1]
  name: 'database-admin-password'
  properties: { value: databaseAdminPassword }
}
resource runtimePassword 'Microsoft.KeyVault/vaults/secrets@2023-07-01' = {
  parent: vaults[1]
  name: 'database-runtime-password'
  properties: { value: runtimeDatabasePassword }
}
output databaseHost string = postgres.properties.fullyQualifiedDomainName
output runtimeVaultName string = vaults[0].name
output bootstrapVaultName string = vaults[1].name
output runtimeIdentityName string = runtimeIdentity.name
output bootstrapIdentityName string = bootstrapIdentity.name
output runtimeIdentityClientId string = runtimeIdentity.properties.clientId
output bootstrapIdentityClientId string = bootstrapIdentity.properties.clientId


