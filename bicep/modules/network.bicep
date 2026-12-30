param virtualNetworkName string
param publicIpAddressName string
param location string
param tags object
resource vnet 'Microsoft.Network/virtualNetworks@2024-05-01' = {
  name: virtualNetworkName
  location: location
  tags: tags
  properties: {
    addressSpace: { addressPrefixes: ['10.90.0.0/16'] }
    subnets: [
      { name: 'nodes', properties: { addressPrefix: '10.90.0.0/20' } }
      { name: 'database', properties: {
        addressPrefix: '10.90.16.0/24'
        delegations: [{ name: 'postgres', properties: { serviceName: 'Microsoft.DBforPostgreSQL/flexibleServers' } }]
      } }
      { name: 'private-endpoints', properties: { addressPrefix: '10.90.17.0/24', privateEndpointNetworkPolicies: 'Disabled' } }
    ]
  }
}
resource publicIp 'Microsoft.Network/publicIPAddresses@2024-05-01' = {
  name: publicIpAddressName
  location: location
  tags: tags
  sku: { name: 'Standard' }
  properties: { publicIPAllocationMethod: 'Static' }
}
output vnetId string = vnet.id
output vnetName string = vnet.name
output nodeSubnetId string = '${vnet.id}/subnets/nodes'
output databaseSubnetId string = '${vnet.id}/subnets/database'
output privateEndpointSubnetId string = '${vnet.id}/subnets/private-endpoints'
output databaseSubnetCidr string = '10.90.16.0/24'
output publicIpName string = publicIp.name
output publicIp string = publicIp.properties.ipAddress

