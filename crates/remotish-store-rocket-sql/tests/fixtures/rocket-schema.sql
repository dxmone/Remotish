-- Testschema som efterliknar Rocket Remote Desktops tabellstruktur.
-- Skrivet av Remotish utifrån dokumenterade tabell- och kolumnnamn; används bara i integrationstester.

CREATE TABLE dbo.Items (
    ItemId       uniqueidentifier NOT NULL,
    ParentItemId uniqueidentifier NOT NULL,
    UserId       uniqueidentifier NOT NULL,
    NodeTypeId   uniqueidentifier NOT NULL,
    Text         nvarchar(100)    NOT NULL,
    Description  nvarchar(MAX)    NULL,
    ImageId      uniqueidentifier NULL,
    ExternalId   nvarchar(255)    NULL,
    Private      bit              NOT NULL DEFAULT 0,
    CONSTRAINT PK_Items PRIMARY KEY (ItemId, UserId)
);
CREATE INDEX IX_Items_Parent ON dbo.Items (ParentItemId, UserId);

CREATE TABLE dbo.ItemProperties (
    ItemId         uniqueidentifier NOT NULL,
    UserId         uniqueidentifier NOT NULL,
    RolePropertyId uniqueidentifier NOT NULL,
    Data           nvarchar(MAX)    NULL,
    CONSTRAINT PK_ItemProperties PRIMARY KEY (ItemId, UserId, RolePropertyId)
);

CREATE TABLE dbo.ItemPropertiesUsage (
    ItemId         uniqueidentifier NOT NULL,
    UserId         uniqueidentifier NOT NULL,
    RolePropertyId uniqueidentifier NOT NULL,
    Usage          int              NOT NULL,
    CONSTRAINT PK_ItemPropertiesUsage PRIMARY KEY (ItemId, UserId, RolePropertyId)
);

-- Rotnoder som i Rockets Initialize.
INSERT INTO dbo.Items (ItemId, ParentItemId, UserId, NodeTypeId, Text) VALUES
 ('A49EC8A7-829D-4F7B-93CC-45212E2C2A0C', '00000000-0000-0000-0000-000000000000', '00000000-0000-0000-0000-000000000000', '09EDDA48-3DD6-42D6-861C-9D34ED72497D', N'Connections'),
 ('16C28A47-16AD-42B9-85BA-9DE886E1A1C9', '00000000-0000-0000-0000-000000000000', '00000000-0000-0000-0000-000000000000', '06952E90-F9E1-4243-BA07-632C56AB05DC', N'Credentials'),
 ('547F8066-BB00-45C0-85B7-98B4F73B9477', '00000000-0000-0000-0000-000000000000', '00000000-0000-0000-0000-000000000000', '0BC4CB7E-1F94-438F-9777-628A28260BD1', N'Applications'),
 ('DD8F83D8-5F59-4F4D-A164-71D47FD8ABF2', '00000000-0000-0000-0000-000000000000', '00000000-0000-0000-0000-000000000000', '0C754856-E7D5-4620-8EED-DBC9279956D1', N'Favorites');

-- En mapp och en anslutning som Rocket skulle ha skrivit, med ett egenskapsblock i XML.
INSERT INTO dbo.Items (ItemId, ParentItemId, UserId, NodeTypeId, Text, Description) VALUES
 ('11111111-1111-1111-1111-111111111111', 'A49EC8A7-829D-4F7B-93CC-45212E2C2A0C', '00000000-0000-0000-0000-000000000000', '09EDDA48-3DD6-42D6-861C-9D34ED72497D', N'Servrar', NULL),
 ('22222222-2222-2222-2222-222222222222', '11111111-1111-1111-1111-111111111111', '00000000-0000-0000-0000-000000000000', '6571EF77-59AE-4D4F-ABA4-C76082BF2508', N'Filserver', N'Rocket-skapad');
INSERT INTO dbo.ItemProperties (ItemId, UserId, RolePropertyId, Data) VALUES
 ('22222222-2222-2222-2222-222222222222', '00000000-0000-0000-0000-000000000000', '99999999-0000-0000-0000-000000000001',
  N'<ConnectionProperties><Destination>fs01.domain.local:3390</Destination><Protocol>RDP</Protocol></ConnectionProperties>'),
 ('22222222-2222-2222-2222-222222222222', '00000000-0000-0000-0000-000000000000', '99999999-0000-0000-0000-000000000002',
  N'<CredentialsProperties><Username>thomas</Username><Domain>EXAMPLE</Domain><Password>AQAAAOpaque</Password></CredentialsProperties>');
