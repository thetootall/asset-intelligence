targetScope = 'resourceGroup'

@minLength(3)
@maxLength(12)
param prefix string
param location string = resourceGroup().location
@description('Recipient tenant. Must match the active Azure subscription tenant.')
param identityTenantId string = tenant().tenantId
@minLength(1)
param operatorCidrs array
@minLength(1)
param aksAdminGroupObjectIds array
param credentialOperatorObjectIds array
@secure()
param databaseAdminPassword string
@secure()
param runtimeDatabasePassword string
param kubernetesVersion string
param nodeVmSize string = 'Standard_D4ds_v5'
@description('Three eligible nodes permit a surge while two replicas use strict same-role node anti-affinity.')
@minValue(3)
@maxValue(20)
param nodeCount int = 3
param databaseSku string = 'Standard_D2ds_v5'
param databaseStorageGb int = 128
param tags object = { workload: 'collector', managedBy: 'bicep' }

module network 'modules/network.bicep' = {
  name: 'network'
  params: { prefix: prefix, location: location, tags: tags }
}
module data 'modules/data.bicep' = {
  name: 'data'
  params: {
    prefix: prefix
    location: location
    tags: tags
    vnetId: network.outputs.vnetId
    databaseSubnetId: network.outputs.databaseSubnetId
    privateEndpointSubnetId: network.outputs.privateEndpointSubnetId
    identityTenantId: identityTenantId
    credentialOperatorObjectIds: credentialOperatorObjectIds
    operatorCidrs: operatorCidrs
    databaseAdminPassword: databaseAdminPassword
    runtimeDatabasePassword: runtimeDatabasePassword
    databaseSku: databaseSku
    databaseStorageGb: databaseStorageGb
  }
}
module compute 'modules/compute.bicep' = {
  name: 'compute'
  params: {
    prefix: prefix
    location: location
    tags: tags
    nodeSubnetId: network.outputs.nodeSubnetId
    vnetName: network.outputs.vnetName
    publicIpName: network.outputs.publicIpName
    identityTenantId: identityTenantId
    operatorCidrs: operatorCidrs
    aksAdminGroupObjectIds: aksAdminGroupObjectIds
    kubernetesVersion: kubernetesVersion
    nodeVmSize: nodeVmSize
    nodeCount: nodeCount
  }
}
module federation 'modules/federation.bicep' = {
  name: 'vault-federation'
  params: {
    oidcIssuer: compute.outputs.oidcIssuer
    runtimeIdentityName: data.outputs.runtimeIdentityName
    bootstrapIdentityName: data.outputs.bootstrapIdentityName
  }
}
output runtime object = {
  resourceGroup: resourceGroup().name
  identityTenantId: identityTenantId
  aksName: compute.outputs.aksName
  oidcIssuer: compute.outputs.oidcIssuer
  registry: compute.outputs.registryLoginServer
  publicIp: network.outputs.publicIp
  publicIpName: network.outputs.publicIpName
  databaseHost: data.outputs.databaseHost
  databaseSubnetCidr: network.outputs.databaseSubnetCidr
  runtimeVaultName: data.outputs.runtimeVaultName
  bootstrapVaultName: data.outputs.bootstrapVaultName
  runtimeIdentityClientId: data.outputs.runtimeIdentityClientId
  bootstrapIdentityClientId: data.outputs.bootstrapIdentityClientId
}

