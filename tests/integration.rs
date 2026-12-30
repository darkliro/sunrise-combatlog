//! End-to-end lifecycle, combat event, command, penalty, panel and display tests.

use std::collections::HashMap;
use std::fmt::Display;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use sunrise_combatlog::{
    ADMIN_PERMISSION, CombatLogConfig, CombatLogPenalty, CombatLogPlugin, CombatLogService,
    CommandFilterMode, PLUGIN_NAME, ZoneConfig, ZoneKind, save_config,
};
use sunrise_plugin_sdk::actor::{CommandActor, VecMessageSink};
use sunrise_plugin_sdk::admin::{BanList, OperatorList, Whitelist};
use sunrise_plugin_sdk::admin_panel::PanelWidget;
use sunrise_plugin_sdk::capabilities::BatchHost;
use sunrise_plugin_sdk::combat::{DamageCause, DamageSource};
use sunrise_plugin_sdk::command::{
    CommandDispatcher, CommandHandler, CommandOwner, CommandSpec, TabCompleter,
};
use sunrise_plugin_sdk::component::Component;
use sunrise_plugin_sdk::config::{ConfigStore, MemoryConfigStore, ScopedConfigStore};
use sunrise_plugin_sdk::display::{DisplayEngine, DisplayHost};
use sunrise_plugin_sdk::entity::EntityId;
use sunrise_plugin_sdk::error::SdkResult;
use sunrise_plugin_sdk::event::{EventBus, dispatch_event, dispatch_event_observe};
use sunrise_plugin_sdk::events::combat::{CriticalHitEvent, KnockbackEvent, SweepAttackEvent};
use sunrise_plugin_sdk::events::entity::EntityDamageByEntityEvent;
use sunrise_plugin_sdk::events::player::{
    PlayerCommandPreprocessEvent, PlayerDeathEvent, PlayerJoinEvent, PlayerMoveEvent,
    PlayerQuitEvent, PlayerTeleportEvent, PlayerToggleFlightEvent, TeleportCause,
};
use sunrise_plugin_sdk::feedback::FeedbackSink;
use sunrise_plugin_sdk::folia::{
    AsyncScheduler, EntityScheduler, FoliaHost, FoliaSchedulerHandle, GlobalRegionScheduler,
    RegionScheduler,
};
use sunrise_plugin_sdk::identity::{PlayerId, PlayerRef, WorldId};
use sunrise_plugin_sdk::item::{ItemStack, MaterialId};
use sunrise_plugin_sdk::lifecycle::PluginLogger;
use sunrise_plugin_sdk::manager::{PluginManager, PluginState};
use sunrise_plugin_sdk::ops::{AuditRecord, AuditSink};
use sunrise_plugin_sdk::pdc::NamespacedKey;
use sunrise_plugin_sdk::permission::{MapPermissionProvider, PermissionProvider, Tristate};
use sunrise_plugin_sdk::player::{MockPlayer, OfflinePlayer, Player};
use sunrise_plugin_sdk::plugin::{CommandResult, ServiceRegistry};
use sunrise_plugin_sdk::prelude::SdkError;
use sunrise_plugin_sdk::recipe::RecipeRegistry;
use sunrise_plugin_sdk::scoreboard::Scoreboard;
use sunrise_plugin_sdk::server::{DynScheduler, PluginHost, ServerContext, TickPhase};
use sunrise_plugin_sdk::spatial::{BlockPos, Location};
use sunrise_plugin_sdk::world::{MockWorld, World};

fn ok<T, E: Display>(result: Result<T, E>) -> T {
    match result {
        Ok(value) => value,
        Err(err) => panic!("unexpected error: {err}"),
    }
}

fn world_id() -> WorldId {
    ok(WorldId::new("overworld"))
}

fn player_id(id: u8) -> PlayerId {
    PlayerId::new(u128::from(id))
}

fn actor(id: u8, name: &str) -> CommandActor {
    CommandActor::player(PlayerRef::new(player_id(id), name), None)
}

#[derive(Default)]
struct RecordingAuditSink {
    records: Vec<AuditRecord>,
}

impl AuditSink for RecordingAuditSink {
    fn record(&mut self, record: AuditRecord) -> SdkResult<()> {
        self.records.push(record);
        Ok(())
    }
}

struct TestHost {
    host: LiveServerHostCompat,
    display: DisplayEngine,
    audit: RecordingAuditSink,
}

type LiveServerHostCompat = sunrise_plugin_sdk::live_host::LiveServerHost;

impl TestHost {
    fn new() -> Self {
        Self {
            host: LiveServerHostCompat::new(),
            display: DisplayEngine::new(),
            audit: RecordingAuditSink::default(),
        }
    }

    fn add_world(&mut self, world: MockWorld) {
        self.host.server_mut().add_world(world);
    }

    fn add_player(&mut self, id: u8, name: &str) {
        self.host.server_mut().add_player(MockPlayer::new(
            player_id(id),
            name,
            Location::at(world_id(), f64::from(id), 64.0, 0.0),
        ));
    }

    fn config(&self) -> &MemoryConfigStore {
        self.host.server().config()
    }

    fn mock_player(&self, id: u8) -> Option<&MockPlayer> {
        self.host.server().mock_player(player_id(id))
    }

    fn run_command(
        &mut self,
        actor: &CommandActor,
        line: &str,
    ) -> (SdkResult<CommandResult>, Vec<String>) {
        let mut sink = VecMessageSink::new();
        let dispatcher = std::mem::take(self.host.commands_mut());
        let result = dispatcher.dispatch(actor, self, line, &mut sink);
        *self.host.commands_mut() = dispatcher;
        (result, sink.messages().to_vec())
    }
}

impl ServerContext for TestHost {
    fn with_world(&mut self, id: &WorldId, f: &mut dyn FnMut(&mut dyn World)) -> bool {
        <LiveServerHostCompat as ServerContext>::with_world(&mut self.host, id, f)
    }

    fn batch_host(&mut self) -> Option<&mut dyn BatchHost> {
        None
    }

    fn chunk_world_host(
        &mut self,
    ) -> Option<&mut dyn sunrise_plugin_sdk::chunk_world::ChunkWorldHost> {
        None
    }

    fn display_host(&mut self) -> Option<&mut dyn DisplayHost> {
        Some(&mut self.display)
    }

    fn inventory_tx_host(
        &mut self,
    ) -> Option<&mut dyn sunrise_plugin_sdk::inventory_tx::InventoryTxHost> {
        None
    }

    fn network_host(&mut self) -> Option<&mut dyn sunrise_plugin_sdk::network::NetworkHost> {
        None
    }

    fn custom_entity_host(
        &mut self,
    ) -> Option<&mut dyn sunrise_plugin_sdk::custom_entity::CustomEntityHost> {
        None
    }

    fn effect_host(&mut self) -> Option<&mut dyn sunrise_plugin_sdk::effect::EffectHost> {
        None
    }

    fn hologram_host(&mut self) -> Option<&mut dyn sunrise_plugin_sdk::hologram::HologramHost> {
        None
    }

    fn audit_sink(&mut self) -> Option<&mut dyn AuditSink> {
        Some(&mut self.audit)
    }

    fn player_by_entity(&self, id: EntityId) -> Option<PlayerId> {
        <LiveServerHostCompat as ServerContext>::player_by_entity(&self.host, id)
    }

    fn is_primary_thread(&self) -> bool {
        true
    }

    fn tick_phase(&self) -> TickPhase {
        TickPhase::Idle
    }

    fn world_ids(&self) -> Vec<WorldId> {
        <LiveServerHostCompat as ServerContext>::world_ids(&self.host)
    }

    fn online_players(&self) -> Vec<PlayerRef> {
        <LiveServerHostCompat as ServerContext>::online_players(&self.host)
    }

    fn with_player(&mut self, id: PlayerId, f: &mut dyn FnMut(&mut dyn Player)) -> bool {
        <LiveServerHostCompat as ServerContext>::with_player(&mut self.host, id, f)
    }

    fn player_by_name(&self, name: &str) -> Option<PlayerId> {
        <LiveServerHostCompat as ServerContext>::player_by_name(&self.host, name)
    }

    fn online_player_ids(&self) -> Vec<PlayerId> {
        <LiveServerHostCompat as ServerContext>::online_player_ids(&self.host)
    }

    fn offline_player(&self, id: PlayerId) -> Option<&dyn OfflinePlayer> {
        <LiveServerHostCompat as ServerContext>::offline_player(&self.host, id)
    }

    fn offline_player_by_name(&self, name: &str) -> Option<&dyn OfflinePlayer> {
        <LiveServerHostCompat as ServerContext>::offline_player_by_name(&self.host, name)
    }

    fn broadcast(&mut self, msg: &Component) {
        <LiveServerHostCompat as ServerContext>::broadcast(&mut self.host, msg)
    }

    fn feedback_mut(&mut self) -> &mut dyn FeedbackSink {
        <LiveServerHostCompat as ServerContext>::feedback_mut(&mut self.host)
    }

    fn permissions(&self) -> &dyn PermissionProvider {
        <LiveServerHostCompat as ServerContext>::permissions(&self.host)
    }

    fn permissions_mut(&mut self) -> &mut dyn PermissionProvider {
        <LiveServerHostCompat as ServerContext>::permissions_mut(&mut self.host)
    }

    fn config(&self) -> &dyn ConfigStore {
        <LiveServerHostCompat as ServerContext>::config(&self.host)
    }

    fn logger(&self) -> &dyn PluginLogger {
        <LiveServerHostCompat as ServerContext>::logger(&self.host)
    }

    fn data_dir(&self) -> &Path {
        <LiveServerHostCompat as ServerContext>::data_dir(&self.host)
    }

    fn folia_handle(&self) -> FoliaSchedulerHandle {
        <LiveServerHostCompat as ServerContext>::folia_handle(&self.host)
    }

    fn scheduler_mut(&mut self) -> &mut dyn DynScheduler {
        <LiveServerHostCompat as ServerContext>::scheduler_mut(&mut self.host)
    }

    fn services(&self) -> &ServiceRegistry {
        <LiveServerHostCompat as ServerContext>::services(&self.host)
    }

    fn services_mut(&mut self) -> &mut ServiceRegistry {
        <LiveServerHostCompat as ServerContext>::services_mut(&mut self.host)
    }

    fn scoreboard(&self) -> &Scoreboard {
        <LiveServerHostCompat as ServerContext>::scoreboard(&self.host)
    }

    fn scoreboard_mut(&mut self) -> &mut Scoreboard {
        <LiveServerHostCompat as ServerContext>::scoreboard_mut(&mut self.host)
    }

    fn ban_list_mut(&mut self) -> &mut BanList {
        <LiveServerHostCompat as ServerContext>::ban_list_mut(&mut self.host)
    }

    fn whitelist_mut(&mut self) -> &mut Whitelist {
        <LiveServerHostCompat as ServerContext>::whitelist_mut(&mut self.host)
    }

    fn operators_mut(&mut self) -> &mut OperatorList {
        <LiveServerHostCompat as ServerContext>::operators_mut(&mut self.host)
    }

    fn register_command(
        &mut self,
        owner: CommandOwner<'_>,
        spec: CommandSpec,
        handler: CommandHandler,
    ) -> SdkResult<()> {
        <LiveServerHostCompat as ServerContext>::register_command(
            &mut self.host,
            owner,
            spec,
            handler,
        )
    }

    fn register_command_with_completer(
        &mut self,
        owner: CommandOwner<'_>,
        spec: CommandSpec,
        handler: CommandHandler,
        completer: TabCompleter,
    ) -> SdkResult<()> {
        <LiveServerHostCompat as ServerContext>::register_command_with_completer(
            &mut self.host,
            owner,
            spec,
            handler,
            completer,
        )
    }

    fn recipes_mut(&mut self) -> &mut RecipeRegistry {
        <LiveServerHostCompat as ServerContext>::recipes_mut(&mut self.host)
    }

    fn event_bus(&self) -> &EventBus {
        <LiveServerHostCompat as ServerContext>::event_bus(&self.host)
    }

    fn event_bus_mut(&mut self) -> &mut EventBus {
        <LiveServerHostCompat as ServerContext>::event_bus_mut(&mut self.host)
    }

    fn global_scheduler_mut(&mut self) -> &mut dyn GlobalRegionScheduler {
        <LiveServerHostCompat as ServerContext>::global_scheduler_mut(&mut self.host)
    }

    fn region_scheduler_mut(&mut self) -> &mut dyn RegionScheduler {
        <LiveServerHostCompat as ServerContext>::region_scheduler_mut(&mut self.host)
    }

    fn entity_scheduler_mut(&mut self) -> &mut dyn EntityScheduler {
        <LiveServerHostCompat as ServerContext>::entity_scheduler_mut(&mut self.host)
    }

    fn async_scheduler_mut(&mut self) -> &mut dyn AsyncScheduler {
        <LiveServerHostCompat as ServerContext>::async_scheduler_mut(&mut self.host)
    }

    fn dispatch_depth(&self) -> usize {
        <LiveServerHostCompat as ServerContext>::dispatch_depth(&self.host)
    }

    fn enter_dispatch(&mut self) -> SdkResult<()> {
        <LiveServerHostCompat as ServerContext>::enter_dispatch(&mut self.host)
    }

    fn exit_dispatch(&mut self) {
        <LiveServerHostCompat as ServerContext>::exit_dispatch(&mut self.host)
    }
}

impl sunrise_plugin_sdk::server::CommandHost for TestHost {
    fn commands_mut(&mut self) -> &mut CommandDispatcher {
        self.host.commands_mut()
    }
}

impl FoliaHost for TestHost {
    fn cancel_plugin(&mut self, plugin: &str) -> usize {
        <LiveServerHostCompat as FoliaHost>::cancel_plugin(&mut self.host, plugin)
    }
}

impl PluginHost for TestHost {
    fn cancel_plugin_tasks(&mut self, name: &str) -> usize {
        self.host.cancel_plugin_tasks(name)
    }

    fn revoke_plugin_generations(&mut self, name: &str) {
        <LiveServerHostCompat as PluginHost>::revoke_plugin_generations(&mut self.host, name);
    }
}

struct Fixture {
    host: TestHost,
    manager: PluginManager,
    service: Arc<CombatLogService>,
    entities: HashMap<u8, EntityId>,
    now: Arc<AtomicU64>,
}

fn setup(
    config: CombatLogConfig,
    players: &[(u8, &str)],
    admin_players: &[u8],
) -> SdkResult<Fixture> {
    let now = Arc::new(AtomicU64::new(100_000));
    let clock_now = Arc::clone(&now);
    let clock: Arc<dyn Fn() -> u64 + Send + Sync> =
        Arc::new(move || clock_now.load(Ordering::SeqCst));
    let service = Arc::new(CombatLogService::with_clock(config, clock));

    let world = world_id();
    let mut mock_world = MockWorld::new(world.clone());
    let kind = NamespacedKey::minecraft("player")?;
    let mut entities = HashMap::new();
    for (id, name) in players {
        let location = Location::at(world.clone(), f64::from(*id), 64.0, 0.0);
        let entity = mock_world.spawn_player_entity(player_id(*id), kind.clone(), location)?;
        entities.insert(*id, entity);
        let _ = name;
    }

    let mut host = TestHost::new();
    host.add_world(mock_world);
    let mut permissions = MapPermissionProvider::new();
    for id in admin_players {
        permissions.set(player_id(*id), ADMIN_PERMISSION, Tristate::True);
    }
    host.host
        .server_mut()
        .set_permission_provider(Box::new(permissions));
    for (id, name) in players {
        host.add_player(*id, name);
    }

    let mut manager = PluginManager::new();
    manager.register(Box::new(CombatLogPlugin::with_service(Arc::clone(
        &service,
    ))))?;
    manager.enable_plugin(PLUGIN_NAME, &mut host)?;
    Ok(Fixture {
        host,
        manager,
        service,
        entities,
        now,
    })
}

fn trigger_pvp_damage(fixture: &mut Fixture, attacker: u8, victim: u8) -> SdkResult<()> {
    let attacker_entity = match fixture.entities.get(&attacker) {
        Some(entity) => *entity,
        None => panic!("missing attacker entity"),
    };
    let victim_entity = match fixture.entities.get(&victim) {
        Some(entity) => *entity,
        None => panic!("missing victim entity"),
    };
    let source = DamageSource::new(
        NamespacedKey::minecraft("player_attack")?,
        Some(attacker_entity),
        Some(attacker_entity),
        None,
    )?;
    let mut event = EntityDamageByEntityEvent {
        entity_id: victim_entity,
        damager_id: attacker_entity,
        world: world_id(),
        pos: BlockPos::new(0, 64, 0),
        damage: 4.0,
        final_damage: 4.0,
        cause: DamageCause::EntityAttack,
        source,
        cancelled: false,
    };
    dispatch_event(&mut fixture.host, &mut event)?;
    Ok(())
}

fn has_message(host: &TestHost, id: u8, needle: &str) -> bool {
    host.mock_player(id).is_some_and(|player| {
        player
            .sent_components()
            .iter()
            .any(|line| line.to_plain_text().contains(needle))
    })
}

fn has_action_bar(host: &TestHost, id: u8, needle: &str) -> bool {
    host.mock_player(id).is_some_and(|player| {
        player
            .sent_action_bars()
            .iter()
            .any(|line| line.to_plain_text().contains(needle))
    })
}

#[test]
fn enable_registers_service_and_disable_cleans_up() -> SdkResult<()> {
    let mut fixture = setup(CombatLogConfig::default(), &[(1, "Alice")], &[])?;
    assert_eq!(
        fixture.manager.state(PLUGIN_NAME),
        Some(&PluginState::Enabled)
    );
    assert!(fixture.host.services().contains::<CombatLogService>());
    assert!(
        fixture
            .host
            .config()
            .exists(&format!("{PLUGIN_NAME}/combatlog.toml"))
    );
    fixture
        .manager
        .disable_plugin(PLUGIN_NAME, &mut fixture.host)?;
    assert_eq!(
        fixture.manager.state(PLUGIN_NAME),
        Some(&PluginState::Disabled)
    );
    assert!(!fixture.host.services().contains::<CombatLogService>());
    Ok(())
}

#[test]
fn pvp_damage_tags_refreshes_and_expires_with_display() -> SdkResult<()> {
    let mut fixture = setup(CombatLogConfig::default(), &[(1, "Alice"), (2, "Bob")], &[])?;
    trigger_pvp_damage(&mut fixture, 1, 2)?;
    assert!(fixture.service.is_tagged(player_id(1)));
    assert!(fixture.service.is_tagged(player_id(2)));
    assert_eq!(fixture.service.remaining_ms(player_id(1)), Some(15_000));
    assert!(has_action_bar(&fixture.host, 1, "Combat tagged: 15s"));
    assert!(has_action_bar(&fixture.host, 2, "Combat tagged: 15s"));

    let handle = fixture.service.boss_bar_handle(player_id(1));
    assert!(handle.is_some());
    if let Some(handle) = handle {
        assert!(fixture.host.display.boss_bar(handle).is_some());
        assert!(
            fixture
                .host
                .display
                .boss_bar_viewers(handle)
                .is_some_and(|viewers| viewers.contains(&player_id(1)))
        );
    }

    fixture.now.store(105_000, Ordering::SeqCst);
    trigger_pvp_damage(&mut fixture, 1, 2)?;
    assert_eq!(fixture.service.remaining_ms(player_id(2)), Some(15_000));

    // Knockback, critical and sweep events also refresh tags.
    let alice_entity = match fixture.entities.get(&1) {
        Some(entity) => *entity,
        None => panic!("missing entity"),
    };
    let bob_entity = match fixture.entities.get(&2) {
        Some(entity) => *entity,
        None => panic!("missing entity"),
    };
    let mut knockback = KnockbackEvent::new(bob_entity, Default::default())
        .with_attacker(alice_entity)
        .with_source(sunrise_plugin_sdk::events::ActionSource::player(player_id(
            1,
        )));
    dispatch_event(&mut fixture.host, &mut knockback)?;
    assert!(fixture.service.is_tagged(player_id(1)));

    let mut critical = CriticalHitEvent::new(alice_entity, 5.0).with_target(bob_entity);
    dispatch_event(&mut fixture.host, &mut critical)?;
    assert!(fixture.service.is_tagged(player_id(2)));

    let mut sweep = SweepAttackEvent::new(player_id(1), 3.0).with_targets(vec![bob_entity]);
    dispatch_event(&mut fixture.host, &mut sweep)?;
    assert!(fixture.service.is_tagged(player_id(2)));

    fixture.now.store(125_000, Ordering::SeqCst);
    fixture.host.host.advance_folia(20);
    assert!(!fixture.service.is_tagged(player_id(1)));
    assert!(!fixture.service.is_tagged(player_id(2)));
    assert!(has_action_bar(&fixture.host, 1, "combat tag has expired"));
    Ok(())
}

#[test]
fn blocked_commands_pearl_and_elytra_while_tagged() -> SdkResult<()> {
    let mut fixture = setup(CombatLogConfig::default(), &[(1, "Alice"), (2, "Bob")], &[])?;
    trigger_pvp_damage(&mut fixture, 1, 2)?;

    let mut spawn = PlayerCommandPreprocessEvent {
        player: player_id(1),
        message: "/spawn".to_owned(),
        cancelled: false,
    };
    dispatch_event(&mut fixture.host, &mut spawn)?;
    assert!(spawn.cancelled);
    assert!(has_message(&fixture.host, 1, "cannot use /spawn"));

    let mut allowed = PlayerCommandPreprocessEvent {
        player: player_id(1),
        message: "/msg Bob hi".to_owned(),
        cancelled: false,
    };
    dispatch_event(&mut fixture.host, &mut allowed)?;
    assert!(!allowed.cancelled);

    let location = Location::at(world_id(), 1.0, 64.0, 0.0);
    let mut pearl = PlayerTeleportEvent {
        player: player_id(1),
        from: location.clone(),
        to: location,
        cause: TeleportCause::EnderPearl,
        cancelled: false,
    };
    dispatch_event(&mut fixture.host, &mut pearl)?;
    assert!(pearl.cancelled);
    assert!(has_message(&fixture.host, 1, "Ender pearls are disabled"));

    let mut flight = PlayerToggleFlightEvent {
        player: player_id(1),
        is_flying: true,
        cancelled: false,
    };
    dispatch_event(&mut fixture.host, &mut flight)?;
    assert!(flight.cancelled);
    assert!(
        fixture
            .host
            .mock_player(1)
            .is_some_and(|player| !player.is_flying())
    );
    assert!(has_message(&fixture.host, 1, "Elytra flight is disabled"));

    // Untagged players keep their commands and movement abilities.
    let mut untagged_spawn = PlayerCommandPreprocessEvent {
        player: player_id(2),
        message: "/spawn".to_owned(),
        cancelled: false,
    };
    assert!(fixture.service.is_tagged(player_id(2)));
    fixture.now.store(200_000, Ordering::SeqCst);
    dispatch_event(&mut fixture.host, &mut untagged_spawn)?;
    assert!(!untagged_spawn.cancelled);
    Ok(())
}

#[test]
fn disconnect_penalty_audit_and_opponent_notice() -> SdkResult<()> {
    let mut fixture = setup(
        CombatLogConfig {
            penalty: CombatLogPenalty::KillAndDrop,
            ..CombatLogConfig::default()
        },
        &[(1, "Alice"), (2, "Bob")],
        &[],
    )?;
    {
        let item = ItemStack::new(MaterialId::DIAMOND, 3)?;
        let _ = fixture.host.with_player(player_id(2), &mut |player| {
            let _ = player.inventory_mut().set(0, Some(item.clone()));
        });
    }
    trigger_pvp_damage(&mut fixture, 1, 2)?;

    let mut quit = PlayerQuitEvent {
        player: player_id(2),
        quit_message: None,
    };
    dispatch_event_observe(&mut fixture.host, &mut quit)?;

    assert!(!fixture.service.is_tagged(player_id(2)));
    let bob = match fixture.host.mock_player(2) {
        Some(player) => player,
        None => panic!("missing Bob"),
    };
    assert!(matches!(bob.inventory().get(0), Ok(None)));
    assert_eq!(bob.health(), 0.0);
    assert!(has_message(
        &fixture.host,
        1,
        "Bob combat-logged while tagged against you"
    ));
    assert_eq!(fixture.host.audit.records.len(), 1);
    let record = &fixture.host.audit.records[0];
    assert_eq!(record.plugin, PLUGIN_NAME);
    assert_eq!(record.action, "combat_log");
    assert_eq!(record.actor, "Bob");
    assert_eq!(
        record.target.as_deref(),
        Some(player_id(2).to_string().as_str())
    );
    assert_eq!(
        record.detail.as_deref(),
        Some("opponent=Alice;penalty=kill_and_drop")
    );
    assert_eq!(fixture.service.status().offenses_total, 1);
    Ok(())
}

#[test]
fn untag_status_reload_permissions_and_panel() -> SdkResult<()> {
    let mut fixture = setup(
        CombatLogConfig::default(),
        &[(1, "Alice"), (2, "Bob")],
        &[1],
    )?;
    trigger_pvp_damage(&mut fixture, 1, 2)?;

    let bob_actor = actor(2, "Bob");
    let (result, messages) = fixture.host.run_command(&bob_actor, "/combatlog status");
    assert!(matches!(result, Err(SdkError::PermissionDenied { .. })));
    assert!(messages.iter().any(|line| line.contains("permission")));

    let alice_actor = actor(1, "Alice");
    let (result, messages) = fixture.host.run_command(&alice_actor, "/combatlog status");
    assert!(matches!(result, Ok(CommandResult::Ok(_))));
    assert!(
        messages
            .iter()
            .any(|line| line.contains("Alice(vs Bob)") && line.contains("Bob(vs Alice)"))
    );

    let handle = fixture.service.boss_bar_handle(player_id(2));
    let (result, messages) = fixture
        .host
        .run_command(&alice_actor, "/combatlog untag Bob");
    assert!(matches!(result, Ok(CommandResult::Ok(_))));
    assert!(
        messages
            .iter()
            .any(|line| line.contains("Bob is no longer combat-tagged"))
    );
    assert!(!fixture.service.is_tagged(player_id(2)));
    assert!(fixture.service.is_tagged(player_id(1)));
    assert!(
        fixture
            .host
            .audit
            .records
            .iter()
            .any(|record| record.action == "untag")
    );
    if let Some(handle) = handle {
        assert!(fixture.host.display.boss_bar(handle).is_none());
    }

    let (result, messages) = fixture
        .host
        .run_command(&alice_actor, "/combatlog untag Bob");
    assert!(matches!(result, Ok(CommandResult::Error(_))));
    assert!(
        messages
            .iter()
            .any(|line| line.contains("not combat-tagged"))
    );

    let custom = CombatLogConfig {
        tag_duration_seconds: 30,
        blocked_commands: vec!["spawn".to_owned()],
        block_ender_pearls: false,
        block_elytra: false,
        penalty: CombatLogPenalty::Kill,
        ..CombatLogConfig::default()
    };
    let store = ScopedConfigStore::new(fixture.host.config(), PLUGIN_NAME);
    save_config(&store, &custom)?;
    let (result, messages) = fixture.host.run_command(&alice_actor, "/combatlog reload");
    assert!(matches!(result, Ok(CommandResult::Ok(_))));
    assert!(
        messages
            .iter()
            .any(|line| line.contains("tag_duration_seconds=30"))
    );
    assert_eq!(fixture.service.config().tag_duration_seconds, 30);
    assert!(
        fixture
            .host
            .audit
            .records
            .iter()
            .any(|record| record.action == "reload")
    );

    let panel = fixture.service.panel_descriptor();
    assert_eq!(panel.id, PLUGIN_NAME);
    let metric = |label: &str| {
        panel.widgets.iter().find_map(|widget| match widget {
            PanelWidget::Metric {
                label: name, value, ..
            } if name == label => Some(*value),
            _ => None,
        })
    };
    assert_eq!(metric("tagged_players"), Some(1.0));
    assert!(panel.widgets.iter().any(|widget| match widget {
        PanelWidget::Table { columns, rows }
            if columns.first().map(String::as_str) == Some("Restriction") =>
            rows.iter().any(
                |row| row.first().map(String::as_str) == Some("blocked_commands")
                    && row.get(1).map(String::as_str) == Some("spawn")
            ),
        _ => false,
    }));
    assert!(panel.widgets.iter().any(|widget| match widget {
        PanelWidget::Log { lines } => lines.iter().any(|line| line.contains("untagged by Alice")),
        _ => false,
    }));

    let (result, messages) = fixture.host.run_command(&alice_actor, "/combatlog");
    assert!(matches!(result, Ok(CommandResult::Usage(_))));
    assert!(
        messages
            .iter()
            .any(|line| line.contains("/combatlog <subcommand:choice>"))
    );
    let (result, _) = fixture.host.run_command(&alice_actor, "/combatlog nope");
    assert!(matches!(result, Err(SdkError::InvalidArgument(_))));
    Ok(())
}

#[test]
fn kill_credit_credits_opponent_and_clears_tag() -> SdkResult<()> {
    let mut fixture = setup(CombatLogConfig::default(), &[(1, "Alice"), (2, "Bob")], &[])?;
    trigger_pvp_damage(&mut fixture, 1, 2)?;
    let mut death = PlayerDeathEvent {
        player: player_id(2),
        drops: Vec::new(),
        keep_inventory: false,
        dropped_exp: 0,
        death_message: None,
        cancelled: false,
    };
    dispatch_event(&mut fixture.host, &mut death)?;
    assert!(!fixture.service.is_tagged(player_id(2)));
    assert!(has_message(
        &fixture.host,
        1,
        "You defeated Bob and earned the kill credit"
    ));
    assert_eq!(fixture.service.status().kills_total, 1);
    assert!(
        fixture
            .host
            .audit
            .records
            .iter()
            .any(|record| record.action == "kill_credit")
    );
    Ok(())
}

#[test]
fn command_whitelist_mode_blocks_unlisted_commands() -> SdkResult<()> {
    let mut fixture = setup(
        CombatLogConfig {
            command_mode: CommandFilterMode::Whitelist,
            allowed_commands: vec!["msg".to_owned()],
            ..CombatLogConfig::default()
        },
        &[(1, "Alice"), (2, "Bob")],
        &[],
    )?;
    trigger_pvp_damage(&mut fixture, 1, 2)?;
    let mut home = PlayerCommandPreprocessEvent {
        player: player_id(1),
        message: "/home".to_owned(),
        cancelled: false,
    };
    dispatch_event(&mut fixture.host, &mut home)?;
    assert!(home.cancelled);
    assert!(has_message(&fixture.host, 1, "cannot use /home"));
    let mut msg = PlayerCommandPreprocessEvent {
        player: player_id(1),
        message: "/msg Bob hi".to_owned(),
        cancelled: false,
    };
    dispatch_event(&mut fixture.host, &mut msg)?;
    assert!(!msg.cancelled);
    Ok(())
}

#[test]
fn chorus_and_action_cooldowns_apply() -> SdkResult<()> {
    let mut fixture = setup(CombatLogConfig::default(), &[(1, "Alice"), (2, "Bob")], &[])?;
    trigger_pvp_damage(&mut fixture, 1, 2)?;
    let location = Location::at(world_id(), 1.0, 64.0, 0.0);
    let dest = Location::at(world_id(), 2.0, 64.0, 0.0);
    let mut chorus = PlayerTeleportEvent {
        player: player_id(1),
        from: location.clone(),
        to: dest.clone(),
        cause: TeleportCause::ChorusFruit,
        cancelled: false,
    };
    dispatch_event(&mut fixture.host, &mut chorus)?;
    assert!(chorus.cancelled);
    assert!(has_message(&fixture.host, 1, "Chorus fruit is disabled"));

    // Expire the combat tag, then verify the post-use cooldown still applies.
    fixture.now.store(200_000, Ordering::SeqCst);
    let mut allowed_chorus = PlayerTeleportEvent {
        player: player_id(1),
        from: location.clone(),
        to: dest.clone(),
        cause: TeleportCause::ChorusFruit,
        cancelled: false,
    };
    dispatch_event(&mut fixture.host, &mut allowed_chorus)?;
    assert!(!allowed_chorus.cancelled);
    let mut cooled_chorus = PlayerTeleportEvent {
        player: player_id(1),
        from: location.clone(),
        to: dest.clone(),
        cause: TeleportCause::ChorusFruit,
        cancelled: false,
    };
    dispatch_event(&mut fixture.host, &mut cooled_chorus)?;
    assert!(cooled_chorus.cancelled);
    assert!(has_message(&fixture.host, 1, "Chorus fruit is on cooldown"));

    let mut pearl = PlayerTeleportEvent {
        player: player_id(1),
        from: location.clone(),
        to: dest.clone(),
        cause: TeleportCause::EnderPearl,
        cancelled: false,
    };
    dispatch_event(&mut fixture.host, &mut pearl)?;
    assert!(!pearl.cancelled);
    let mut cooled_pearl = PlayerTeleportEvent {
        player: player_id(1),
        from: location,
        to: dest,
        cause: TeleportCause::EnderPearl,
        cancelled: false,
    };
    dispatch_event(&mut fixture.host, &mut cooled_pearl)?;
    assert!(cooled_pearl.cancelled);
    assert!(has_message(
        &fixture.host,
        1,
        "Ender pearls are on cooldown"
    ));

    let mut flight = PlayerToggleFlightEvent {
        player: player_id(1),
        is_flying: true,
        cancelled: false,
    };
    dispatch_event(&mut fixture.host, &mut flight)?;
    assert!(!flight.cancelled);
    let mut cooled_flight = PlayerToggleFlightEvent {
        player: player_id(1),
        is_flying: true,
        cancelled: false,
    };
    dispatch_event(&mut fixture.host, &mut cooled_flight)?;
    assert!(cooled_flight.cancelled);
    assert!(has_message(
        &fixture.host,
        1,
        "Elytra flight is on cooldown"
    ));
    Ok(())
}

#[test]
fn newbie_protection_blocks_pvp_until_expired() -> SdkResult<()> {
    let mut fixture = setup(CombatLogConfig::default(), &[(1, "Alice"), (2, "Bob")], &[])?;
    let mut join = PlayerJoinEvent {
        player: player_id(2),
        join_message: None,
    };
    dispatch_event_observe(&mut fixture.host, &mut join)?;
    assert!(fixture.service.is_newbie_protected(player_id(2)));
    assert!(has_message(&fixture.host, 2, "Newbie protection active"));

    let bob_entity = match fixture.entities.get(&2) {
        Some(entity) => *entity,
        None => panic!("missing bob"),
    };
    let alice_entity = match fixture.entities.get(&1) {
        Some(entity) => *entity,
        None => panic!("missing alice"),
    };
    let source = DamageSource::new(
        NamespacedKey::minecraft("player_attack")?,
        Some(alice_entity),
        Some(alice_entity),
        None,
    )?;
    let mut event = EntityDamageByEntityEvent {
        entity_id: bob_entity,
        damager_id: alice_entity,
        world: world_id(),
        pos: BlockPos::new(0, 64, 0),
        damage: 4.0,
        final_damage: 4.0,
        cause: DamageCause::EntityAttack,
        source,
        cancelled: false,
    };
    dispatch_event(&mut fixture.host, &mut event)?;
    assert!(event.cancelled);
    assert!(!fixture.service.is_tagged(player_id(1)));
    assert!(!fixture.service.is_tagged(player_id(2)));
    assert!(has_message(&fixture.host, 2, "Newbie protection blocked"));

    fixture.now.store(4_000_000, Ordering::SeqCst);
    assert!(!fixture.service.is_newbie_protected(player_id(2)));
    trigger_pvp_damage(&mut fixture, 1, 2)?;
    assert!(fixture.service.is_tagged(player_id(2)));
    Ok(())
}

#[test]
fn safezone_and_combat_barrier_block_tagged_entry() -> SdkResult<()> {
    let zone = |name: &str, min: i32, max: i32| ZoneConfig {
        name: name.to_owned(),
        world: "overworld".to_owned(),
        min_x: min,
        min_y: 0,
        min_z: min,
        max_x: max,
        max_y: 128,
        max_z: max,
        kind: ZoneKind::Safezone,
    };
    let mut fixture = setup(
        CombatLogConfig {
            safezones: vec![zone("spawn", 100, 110)],
            combat_barriers: vec![zone("arena_edge", 200, 210)],
            ..CombatLogConfig::default()
        },
        &[(1, "Alice"), (2, "Bob")],
        &[],
    )?;
    trigger_pvp_damage(&mut fixture, 1, 2)?;
    let outside = Location::at(world_id(), 1.0, 64.0, 0.0);
    let inside_safe = Location::at(world_id(), 105.0, 64.0, 105.0);
    let mut move_into_safe = PlayerMoveEvent {
        player: player_id(1),
        from: outside.clone(),
        to: inside_safe.clone(),
        cancelled: false,
    };
    dispatch_event(&mut fixture.host, &mut move_into_safe)?;
    assert!(move_into_safe.cancelled);
    assert!(has_message(
        &fixture.host,
        1,
        "cannot enter safezone 'spawn'"
    ));

    let inside_barrier = Location::at(world_id(), 205.0, 64.0, 205.0);
    let mut teleport_into_barrier = PlayerTeleportEvent {
        player: player_id(2),
        from: outside.clone(),
        to: inside_barrier.clone(),
        cause: TeleportCause::Plugin,
        cancelled: false,
    };
    dispatch_event(&mut fixture.host, &mut teleport_into_barrier)?;
    assert!(teleport_into_barrier.cancelled);

    let mut leave_barrier = PlayerMoveEvent {
        player: player_id(1),
        from: inside_barrier,
        to: outside.clone(),
        cancelled: false,
    };
    dispatch_event(&mut fixture.host, &mut leave_barrier)?;
    assert!(leave_barrier.cancelled);

    // After tag expiry the same move is allowed.
    fixture.now.store(200_000, Ordering::SeqCst);
    let mut allowed = PlayerMoveEvent {
        player: player_id(1),
        from: outside,
        to: inside_safe,
        cancelled: false,
    };
    dispatch_event(&mut fixture.host, &mut allowed)?;
    assert!(!allowed.cancelled);
    Ok(())
}
