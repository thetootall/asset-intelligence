param prefix string
param aksClusterName string
param containerRegistryName string
param location string
param tags object
param nodeSubnetId string
param vnetName string
param publicIpName string
param identityTenantId string
param operatorCidrs array
param aksAdminGroupObjectIds array
param kubernetesVersion string
param nodeVmSize string
param nodeCount int
resource control 'Microsoft.ManagedIdentity/userAssignedIdentities@2023-01-31' = {
  name: '${prefix}-aks-control'
  location: location
  tags: tags
}
resource kubelet 'Microsoft.ManagedIdentity/userAssignedIdentities@2023-01-31' = {
  name: '${prefix}-aks-kubelet'
  location: location
  tags: tags
}
resource registry 'Microsoft.ContainerRegistry/registries@2023-07-01' = {
  name: containerRegistryName
  location: location
  tags: tags
  sku: { name: 'Basic' }
  properties: { adminUserEnabled: false }
}
resource pull 'Microsoft.Authorization/roleAssignments@2022-04-01' = {
  scope: registry
  name: guid(registry.id, kubelet.id, 'pull')
  properties: { principalId: kubelet.properties.principalId, principalType: 'ServicePrincipal', roleDefinitionId: subscriptionResourceId('Microsoft.Authorization/roleDefinitions','7f951dda-4ed3-4680-a7ca-43fe172d538d') }
}
resource useKubelet 'Microsoft.Authorization/roleAssignments@2022-04-01' = {
  scope: kubelet
  name: guid(kubelet.id, control.id, 'operator')
  properties: { principalId: control.properties.principalId, principalType: 'ServicePrincipal', roleDefinitionId: subscriptionResourceId('Microsoft.Authorization/roleDefinitions','f1a07417-d97a-45cb-824c-7a7467783830') }
}
resource vnet 'Microsoft.Network/virtualNetworks@2024-05-01' existing = { name: vnetName }
resource networkRole 'Microsoft.Authorization/roleAssignments@2022-04-01' = {
  scope: vnet
  name: guid(vnet.id, control.id, 'network')
  properties: { principalId: control.properties.principalId, principalType: 'ServicePrincipal', roleDefinitionId: subscriptionResourceId('Microsoft.Authorization/roleDefinitions','4d97b98b-1d4f-4787-a291-c67834d212e7') }
}
resource pip 'Microsoft.Network/publicIPAddresses@2024-05-01' existing = { name: publicIpName }
resource pipRole 'Microsoft.Authorization/roleAssignments@2022-04-01' = {
  scope: pip
  name: guid(pip.id, control.id, 'network')
  properties: { principalId: control.properties.principalId, principalType: 'ServicePrincipal', roleDefinitionId: subscriptionResourceId('Microsoft.Authorization/roleDefinitions','4d97b98b-1d4f-4787-a291-c67834d212e7') }
}
resource cluster 'Microsoft.ContainerService/managedClusters@2024-10-01' = {
  name: aksClusterName
  location: location
  tags: tags
  identity: { type: 'UserAssigned', userAssignedIdentities: { '${control.id}': {} } }
  properties: {
    dnsPrefix: '${prefix}-aks'
    kubernetesVersion: kubernetesVersion
    enableRBAC: true
    disableLocalAccounts: true
    aadProfile: { managed: true, enableAzureRBAC: false, tenantID: identityTenantId, adminGroupObjectIDs: aksAdminGroupObjectIds }
    apiServerAccessProfile: { authorizedIPRanges: operatorCidrs }
    oidcIssuerProfile: { enabled: true }
    securityProfile: { workloadIdentity: { enabled: true } }
    identityProfile: { kubeletidentity: { resourceId: kubelet.id, clientId: kubelet.properties.clientId, objectId: kubelet.properties.principalId } }
    agentPoolProfiles: [{
      name: 'system'
      mode: 'System'
      type: 'VirtualMachineScaleSets'
      count: nodeCount
      vmSize: nodeVmSize
      osType: 'Linux'
      osSKU: 'AzureLinux'
      vnetSubnetID: nodeSubnetId
      maxPods: 50
    }]
    networkProfile: { networkPlugin: 'azure', networkPluginMode: 'overlay', networkPolicy: 'calico', podCidr: '10.244.0.0/16', serviceCidr: '10.2.0.0/16', dnsServiceIP: '10.2.0.10', outboundType: 'loadBalancer', loadBalancerSku: 'standard' }
    storageProfile: { fileCSIDriver: { enabled: true }, diskCSIDriver: { enabled: true } }
    addonProfiles: { azureKeyvaultSecretsProvider: { enabled: true, config: { enableSecretRotation: 'true', rotationPollInterval: '2m' } } }
  }
  dependsOn: [useKubelet, networkRole, pipRole, pull]
}
output aksName string = cluster.name
output oidcIssuer string = cluster.properties.oidcIssuerProfile.issuerURL
output registryLoginServer string = registry.properties.loginServer

