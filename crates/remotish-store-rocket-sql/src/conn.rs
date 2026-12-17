//! Anslutningen till SQL Server, med automatisk återanslutning.
//!
//! En tiberius-anslutning blir oanvändbar för gott när en skrivning avbryts eller misslyckas mitt i
//! (nätverksavbrott, viloläge, VPN som byter adress, servern som stänger en ledig anslutning):
//! varje senare anrop ger då "connection was left in an inconsistent state … open a new
//! connection". [`Conn`] känner igen sådana fel, slänger anslutningen och öppnar en ny. Anropet
//! som träffade felet görs om en gång på den nya anslutningen, utom inne i en transaktion: där
//! har servern redan rullat tillbaka allt när anslutningen dog, så felet går vidare till den som
//! startade transaktionen.
//!
//! Svaren läses in helt innan de lämnas ut ([`Results`]), så att fel under läsningen också
//! fångas och så att inget lån av anslutningen hänger kvar efter anropet.

use tiberius::{Client, ExecuteResult, Row, ToSql};
use tokio::net::TcpStream;
use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt};

use crate::{Result, SqlError, SqlTarget};

type TdsClient = Client<Compat<TcpStream>>;

pub(crate) struct Conn {
    target: SqlTarget,
    /// `None` när anslutningen är trasig och en ny ska öppnas vid nästa anrop.
    client: Option<TdsClient>,
    /// Sant mellan `BEGIN TRANSACTION` och `COMMIT`/`ROLLBACK` (se `RocketSqlStore::apply`).
    in_transaction: bool,
}

/// Alla resultatmängder från ett anrop, redan inlästa.
pub(crate) struct Results(Vec<Vec<Row>>);

impl Results {
    pub async fn into_first_result(self) -> Result<Vec<Row>> {
        Ok(self.0.into_iter().next().unwrap_or_default())
    }

    pub async fn into_results(self) -> Result<Vec<Vec<Row>>> {
        Ok(self.0)
    }
}

impl Conn {
    pub async fn connect(target: &SqlTarget) -> Result<Self> {
        let client = open(target).await?;
        Ok(Self { target: target.clone(), client: Some(client), in_transaction: false })
    }

    pub fn set_in_transaction(&mut self, on: bool) {
        self.in_transaction = on;
    }

    pub async fn simple_query(&mut self, sql: &str) -> Result<Results> {
        self.run(sql, &[], Kind::Simple).await.map(Outcome::results)
    }

    pub async fn query(&mut self, sql: &str, params: &[&dyn ToSql]) -> Result<Results> {
        self.run(sql, params, Kind::Query).await.map(Outcome::results)
    }

    pub async fn execute(&mut self, sql: &str, params: &[&dyn ToSql]) -> Result<ExecuteResult> {
        self.run(sql, params, Kind::Execute).await.map(Outcome::executed)
    }

    async fn run(&mut self, sql: &str, params: &[&dyn ToSql], kind: Kind) -> Result<Outcome> {
        let fresh = self.client.is_none();
        let result = self.attempt(sql, params, kind).await;
        match result {
            Err(e) if is_connection_lost(&e) => {
                self.client = None;
                // En nyss öppnad anslutning som ändå faller görs inte om; inte heller mitt i en
                // transaktion (de tidigare satserna i den finns inte längre på servern).
                if fresh || self.in_transaction {
                    return Err(e);
                }
                self.attempt(sql, params, kind).await.inspect_err(|e| {
                    if is_connection_lost(e) {
                        self.client = None;
                    }
                })
            }
            other => other,
        }
    }

    async fn attempt(&mut self, sql: &str, params: &[&dyn ToSql], kind: Kind) -> Result<Outcome> {
        if self.client.is_none() {
            if self.in_transaction {
                return Err(SqlError::Rocket("anslutningen till databasen bröts mitt i en transaktion".into()));
            }
            self.client = Some(open(&self.target).await?);
        }
        let client = self.client.as_mut().expect("anslutningen öppnades ovan");
        Ok(match kind {
            Kind::Simple => Outcome::Rows(client.simple_query(sql).await?.into_results().await?),
            Kind::Query => Outcome::Rows(client.query(sql, params).await?.into_results().await?),
            Kind::Execute => Outcome::Executed(client.execute(sql, params).await?),
        })
    }
}

#[derive(Clone, Copy)]
enum Kind {
    Simple,
    Query,
    Execute,
}

enum Outcome {
    Rows(Vec<Vec<Row>>),
    Executed(ExecuteResult),
}

impl Outcome {
    fn results(self) -> Results {
        match self {
            Outcome::Rows(r) => Results(r),
            Outcome::Executed(_) => Results(Vec::new()),
        }
    }

    fn executed(self) -> ExecuteResult {
        match self {
            Outcome::Executed(r) => r,
            Outcome::Rows(_) => unreachable!("execute ger alltid ett ExecuteResult"),
        }
    }
}

async fn open(target: &SqlTarget) -> Result<TdsClient> {
    let config = target.config()?;
    let tcp = if target.instance.is_some() && target.port.is_none() {
        use tiberius::SqlBrowser;
        TcpStream::connect_named(&config).await?
    } else {
        TcpStream::connect(config.get_addr()).await?
    };
    tcp.set_nodelay(true)?;
    Ok(Client::connect(config, tcp.compat_write()).await?)
}

/// Är felet sådant att anslutningen inte går att använda längre?
pub(crate) fn is_connection_lost(e: &SqlError) -> bool {
    use tiberius::error::Error as T;
    match e {
        SqlError::Io(_) => true,
        SqlError::Tds(T::Io { .. } | T::Protocol(_) | T::Tls(_)) => true,
        // Allvarlighetsgrad 20 och uppåt: servern stänger anslutningen.
        SqlError::Tds(T::Server(t)) => t.class() >= 20,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_connection_errors() {
        use tiberius::error::{Error as T, IoErrorKind};
        let poisoned = SqlError::Tds(T::Protocol(
            "connection was left in an inconsistent state by a cancelled write and can no longer be used; open a new connection".into(),
        ));
        assert!(is_connection_lost(&poisoned));
        assert!(is_connection_lost(&SqlError::Tds(T::Io { kind: IoErrorKind::ConnectionReset, message: "reset".into() })));
        assert!(is_connection_lost(&SqlError::Io(std::io::Error::from(std::io::ErrorKind::BrokenPipe))));
        assert!(!is_connection_lost(&SqlError::Tds(T::Conversion("x".into()))));
        assert!(!is_connection_lost(&SqlError::NotRocketSchema("Items")));
    }
}
