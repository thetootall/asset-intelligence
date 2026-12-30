targetScope = 'resourceGroup'

@description('Optional names for resources that must follow your naming standard. Omitted entries are built from prefix.')
type resourceNamesType = {
  virtualNetwork: string?
  publicIp: string?
  aksCluster: string?
  @description('Globally unique. 5-50 lowercase letters or digits.')
  containerRegistry: string?
  @description('Globally unique. 3-63 lowercase letters, digits or hyphens.')
  databaseServer: string?
  @description('Globally unique. 3-24 characters.')
  runtimeVault: string?
  @description('Globally unique. 3-24 characters.')
  bootstrapVault: string?
}
@description('Your short name for this installation: 3-12 lowercase letters, digits or hyphens. It starts most resource names and cannot be changed later without creating new resources.')
@minLength(3)
@maxLength(12)
param prefix string
@description('Azure region for every resource. Defaults to the resource group region.')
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
param resourceNames resourceNamesType = {}

var suffix = uniqueString(resourceGroup().id, prefix)
var names = {
  virtualNetwork: resourceNames.?virtualNetwork ?? '${prefix}-vnet'
  publicIp: resourceNames.?publicIp ?? '${prefix}-web-ip'
  aksCluster: resourceNames.?aksCluster ?? '${prefix}-aks'
  containerRegistry: resourceNames.?containerRegistry ?? 'cr${replace(prefix, '-', '')}${uniqueString(resourceGroup().id)}'
  databaseServer: resourceNames.?databaseServer ?? '${prefix}-pg-${suffix}'
  runtimeVault: resourceNames.?runtimeVault ?? '${prefix}-run-${take(suffix, 6)}'
  bootstrapVault: resourceNames.?bootstrapVault ?? '${prefix}-boot-${take(suffix, 6)}'
}

module network 'modules/network.bicep' = {
  name: 'network'
  params: { virtualNetworkName: names.virtualNetwork, publicIpAddressName: names.publicIp, location: location, tags: tags }
}
module data 'modules/data.bicep' = {
  name: 'data'
  params: {
    prefix: prefix
    location: location
    tags: tags
    databaseServerName: names.databaseServer
    runtimeVaultResourceName: names.runtimeVault
    bootstrapVaultResourceName: names.bootstrapVault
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
    aksClusterName: names.aksCluster
    containerRegistryName: names.containerRegistry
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

