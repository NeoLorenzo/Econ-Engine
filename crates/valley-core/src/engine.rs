//! Complete Life 19 simulation state, event types, daily summaries, and discrete-event engine
//! loop ported from `archive/ts-browser-life19:src/valley/engine.ts` and `summary.ts`.

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::axes::{
    Axe, AxeActor, AxeBook, AxeDayTotals, AxeMaking, AxeTotals, AxeWorldTotals, BrokeEvent,
    CutEvent, DismantledEvent, HeardAsk, LearntEvent, MadeEvent, PromiseEvent, SaleEvent,
    WornEvent,
};
use crate::body::{BodyRoute, energy_at_map, water_at_map};
use crate::calendar::{day_of, minute_of_day, year_of};
use crate::clock::{WakeKind, WakePhase, WakeQueue};
use crate::config::ValleyConfig;
use crate::fire::{FeedEvent, FireEvent};
use crate::fish::{FishStock, fish_capacity};
use crate::food::{EatenTotals, FoodLot, carried_by_food, carried_kcal};
use crate::forager::{
    ForagerView, PlaceGrid, build_food_place_grid, build_place_heights, walk_speed,
};
use crate::geometry::distance_sq;
use crate::growth::{age_milli, age_years};
use crate::huts::{AbandonEvent, Hut, WeatherEvent, hut_whole, sheltered_at};
use crate::kin::{Family, can_walk, children_at_home, parents_at_hearth};
use crate::layout::{
    LayoutError, Talents, ValleyLayout, draw_birth_minutes, draw_natures, draw_talents,
    generate_layout,
};
use crate::lifecycle::{BornEvent, ConceivedEvent, NewPersonParams, new_person, person_skills};
use crate::nature::{PersonNature, SexMetrics, founder_metrics};
use crate::nursing::{FedEvent, milk_only};
use crate::perception::{ObservationEvent, PeopleIndex, PersonMemory, PersonPresence};
use crate::places::{Harvest, PlaceStocks, harvest_of, regrow_places};
use crate::routes::{
    KnowledgeCache, NavMap, Route, SharedNavScratch, chunk_of, nav_from_layout_take,
};
use crate::skills::{
    DerivedSkills, IdeaEvent, SkillState, SkillsEvent, TaskSeconds, founder_skills,
};
use crate::social::{DissolveEvent, FoundEvent, Group, JoinEvent, SocialMember, starting_groups};
use crate::stores::{StoredEvent, family_day_kcal, family_store_target, store_kcal};
use crate::tasks::{RoutePath, TaskActor, TaskKind, TaskRecord};
use crate::ties::{
    GiftEvent, PairedEvent, RefusalEvent, TieDayTotals, TieMap, TiePerson, TogetherEvent,
    companions_on,
};
use crate::trade::{HeardTerms, QuoteEvent, SwapEvent, SwapTotals, TraderState};
use crate::units::{Kcal, Kg, MINUTES_PER_DAY, Minute, Ml, PointCm};
use crate::view::PlaceKind;
use crate::wake::{arrival, dependent_children_of, person_wake_with_workspace};
use crate::ways::{WalkPlan, WayMemory};
use crate::world::world_wake_with_workspace;

/// The observer keeps the last 3 days of events; experiments read daily summaries instead.
pub const EVENT_HISTORY_DAYS: usize = 3;

/// Active pregnancy state recorded on a woman at conception.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pregnancy {
    pub day: i64,
    pub father_id: usize,
}

/// Last observed fish stock for a water body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FishMemory {
    pub stock: i32,
    pub capacity: i32,
    pub minute: Minute,
}

/// Active firewood-for-trade trip target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TripGoal {
    pub goal_spare_wood: i32,
}

/// Cause recorded on a person's death event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DeathCause {
    Starvation,
    Dehydration,
    StarvationAndDehydration,
    Illness,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Produced {
    pub kcal: i64,
    pub wood: i32,
    pub logs: i32,
    pub stones: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Paid {
    pub kcal: i64,
    pub water_loss_ml: i64,
    pub drank_ml: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskStartEvent {
    pub minute: Minute,
    pub forager_id: usize,
    pub task: TaskRecord,
    pub position: PointCm,
    pub ate_kcal: Option<i64>,
    pub spoiled_kcal: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskEndEvent {
    pub minute: Minute,
    pub forager_id: usize,
    pub task: TaskRecord,
    pub position: PointCm,
    pub produced: Produced,
    pub paid: Paid,
    pub ate_kcal: Option<i64>,
    pub spoiled_kcal: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WalkEvent {
    pub minute: Minute,
    pub forager_id: usize,
    pub route_id: usize,
    pub plan: WalkPlan,
    pub rechecked: bool,
    pub way_id: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DrinkEvent {
    pub minute: Minute,
    pub forager_id: usize,
    pub bank_id: usize,
    pub body_id: i32,
    pub seconds: i64,
    pub volume_ml: Ml,
    pub deficit_before_ml: Ml,
    pub deficit_after_ml: Ml,
    pub loss_ml: Ml,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeathEvent {
    pub minute: Minute,
    pub forager_id: usize,
    pub second: i64,
    pub cause: DeathCause,
    pub draw: Option<u32>,
    pub age_milli: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RateChangeEvent {
    pub minute: Minute,
    pub forager_id: usize,
    pub energy_per_hour: Kcal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeliveryEvent {
    pub minute: Minute,
    pub forager_id: usize,
    pub logs: i32,
    pub hut_id: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AxeRequestEvent {
    pub minute: Minute,
    pub forager_id: usize,
    pub other_id: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CarriedEvent {
    pub minute: Minute,
    pub forager_id: usize,
    pub carrier_id: usize,
    pub end_minute: Minute,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MeetEvent {
    pub minute: Minute,
    pub forager_id: usize,
    pub other_id: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FireTendEvent {
    pub minute: Minute,
    pub forager_id: usize,
    pub burned: Kg,
    pub lit: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RegrowthEvent {
    pub minute: Minute,
    pub place_id: usize,
    pub kcal: i32,
    pub lost: i32,
    pub wood: i32,
    pub logs: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FishRegrowthEvent {
    pub minute: Minute,
    pub body_id: i32,
    pub kcal: i64,
    pub remainder: i128,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HarvestEvent {
    pub minute: Minute,
    pub harvest: Harvest,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoreSpoiledEvent {
    pub minute: Minute,
    pub forager_id: usize,
    pub kcal: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExchangeEvent(pub SwapEvent);

/// Complete discrete-event union emitted by `step_valley` / `advance_valley`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ValleyEvent {
    World {
        minute: Minute,
    },
    TaskStart(TaskStartEvent),
    TaskEnd(TaskEndEvent),
    Walk(WalkEvent),
    Drink(DrinkEvent),
    Observation(ObservationEvent),
    Meet(MeetEvent),
    Death(DeathEvent),
    RateChange(RateChangeEvent),
    GroupFounded(FoundEvent),
    GroupJoined(JoinEvent),
    GroupDissolved(DissolveEvent),
    Fire(FireEvent),
    FireTend(FireTendEvent),
    FeedFire(FeedEvent),
    Together(TogetherEvent),
    Gift(GiftEvent),
    Refusal(RefusalEvent),
    Paired(PairedEvent),
    Quote(QuoteEvent),
    Exchange(ExchangeEvent),
    Cut(CutEvent),
    Made(MadeEvent),
    Worn(WornEvent),
    Broke(BrokeEvent),
    Dismantled(DismantledEvent),
    Learnt(LearntEvent),
    Idea(IdeaEvent),
    Skills(SkillsEvent),
    Promise(PromiseEvent),
    AxeRequest(AxeRequestEvent),
    Sale(SaleEvent),
    Delivery(DeliveryEvent),
    Abandon(AbandonEvent),
    Weather(WeatherEvent),
    Stored(StoredEvent),
    FromStore {
        minute: Minute,
        forager_id: usize,
        kcal: i64,
    },
    StoreSpoiled(StoreSpoiledEvent),
    Regrowth(RegrowthEvent),
    FishRegrowth(FishRegrowthEvent),
    Harvest(HarvestEvent),
    Conceived(ConceivedEvent),
    Born(BornEvent),
    Fed(FedEvent),
    Carried(CarriedEvent),
}

impl ValleyEvent {
    /// Actor ID primarily associated with this event, if any.
    pub fn forager_id(&self) -> Option<usize> {
        match self {
            Self::TaskStart(e) => Some(e.forager_id),
            Self::TaskEnd(e) => Some(e.forager_id),
            Self::Walk(e) => Some(e.forager_id),
            Self::Drink(e) => Some(e.forager_id),
            Self::Observation(e) => Some(e.forager_id),
            Self::Meet(e) => Some(e.forager_id),
            Self::Death(e) => Some(e.forager_id),
            Self::RateChange(e) => Some(e.forager_id),
            Self::GroupJoined(e) => Some(e.forager_id),
            Self::FireTend(e) => Some(e.forager_id),
            Self::FeedFire(e) => Some(e.forager_id),
            Self::Together(e) => Some(e.forager_id),
            Self::Gift(e) => Some(e.giver_id),
            Self::Refusal(e) => Some(e.forager_id),
            Self::Paired(e) => Some(e.forager_id),
            Self::Cut(e) => Some(e.forager_id),
            Self::Made(e) => Some(e.forager_id),
            Self::Worn(e) => Some(e.forager_id),
            Self::Broke(e) => Some(e.forager_id),
            Self::Dismantled(e) => Some(e.forager_id),
            Self::Learnt(e) => Some(e.forager_id),
            Self::Idea(e) => Some(e.forager_id),
            Self::Skills(e) => Some(e.forager_id),
            Self::AxeRequest(e) => Some(e.forager_id),
            Self::Delivery(e) => Some(e.forager_id),
            Self::Abandon(e) => Some(e.forager_id),
            Self::Stored(e) => Some(e.forager_id),
            Self::FromStore { forager_id, .. } => Some(*forager_id),
            Self::StoreSpoiled(e) => Some(e.forager_id),
            Self::Conceived(e) => Some(e.forager_id),
            Self::Born(e) => Some(e.forager_id),
            Self::Fed(e) => Some(e.forager_id),
            Self::Carried(e) => Some(e.forager_id),
            _ => None,
        }
    }
}

/// Per-day aggregate seconds spent in each task category.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DaySeconds {
    pub sleep: i64,
    pub rest: i64,
    pub walk: i64,
    pub forage: i64,
    pub gather: i64,
    pub cut: i64,
    pub make: i64,
}

/// Cumulative world totals across the whole simulation run.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ValleyTotals {
    pub wake_ups: i64,
    pub initial_kcal: i64,
    pub regrown_kcal: i64,
    pub fish_grown_kcal: i64,
    pub lost_kcal: i64,
    pub metabolized_kcal: i64,
    pub gathered_kcal: i64,
    pub spoiled_kcal: i64,
    pub initial_wood: i64,
    pub regrown_wood: i64,
    pub gathered_wood: i64,
    pub burned_wood: i64,
    pub swapped_wood: i64,
    pub swapped_kcal: i64,
    pub first_swap_minute: Option<Minute>,
    pub fellen_wood: i64,
    pub initial_logs: i64,
    pub regrown_logs: i64,
    pub logs_cut: i64,
    pub rotted_logs: i64,
    pub initial_stones: i64,
    pub stones_worked: i64,
    pub axe_wood: i64,
    pub axes_made: usize,
    pub axes_worn_out: i64,
    pub axe_sales: i64,
    pub axe_sales_kcal: i64,
}

/// Per-day summary counters matching TypeScript `DaySummary`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DaySummary {
    pub day: i64,
    pub births: i64,
    pub pairings: i64,
    pub conceptions: i64,
    pub illness_deaths: i64,
    pub nursed_kcal: i64,
    pub pregnancy_kcal: i64,
    pub carried_minutes: i64,
    pub living_by_age: [i64; 4],
    pub pregnant: i64,
    pub paired: i64,
    pub wake_ups_by_id: Vec<i64>,
    pub drinking_ml_by_id: Vec<i64>,
    pub water_loss_ml_by_id: Vec<i64>,
    pub max_deficit_ml_by_id: Vec<i64>,
    pub end_deficit_ml_by_id: Vec<i64>,
    pub thirsty_seconds_by_id: Vec<i64>,
    pub seeking_water_seconds_by_id: Vec<i64>,
    pub drinking_seconds_by_id: Vec<i64>,
    pub dehydration_deaths: i64,
    pub starvation_deaths: i64,
    pub fish_catch_by_body: BTreeMap<i32, i64>,
    pub seconds: DaySeconds,
    pub gathered_kcal: i64,
    pub spent_kcal: i64,
    pub alive: i64,
    pub deaths: i64,
    pub bush_stock_kcal: i64,
    pub hazel_stock_kcal: i64,
    pub fish_kcal: i64,
    pub gathered_berries_kcal: i64,
    pub gathered_nuts_kcal: i64,
    pub gathered_fish_kcal: i64,
    pub wood_stock: i64,
    pub end_energy_kcal: Vec<i64>,
    pub spoiled_kcal: i64,
    pub carried_kcal: i64,
    pub gathered_wood: i64,
    pub burned_wood: i64,
    pub sleep_minutes: i64,
    pub cold_sleep_minutes: i64,
    pub swaps: i64,
    pub quotes: i64,
    pub swapped_wood: i64,
    pub swapped_kcal: i64,
    pub forage_rates: Vec<i32>,
    pub wood_rates: Vec<i32>,
    pub forage_seconds_by_id: Vec<i64>,
    pub gather_seconds_by_id: Vec<i64>,
    pub walk_seconds_by_id: Vec<i64>,
    pub gathered_wood_by_id: Vec<i64>,
    pub climbed_cm_by_id: Vec<i64>,
    pub walk_kcal_by_id: Vec<i64>,
    pub groups_standing: i64,
    pub loners: i64,
    pub foundings: i64,
    pub joinings: i64,
    pub dissolutions: i64,
    pub places_seen_by_id: Vec<i64>,
    pub loaded_walk_seconds_by_id: Vec<i64>,
    pub sites_known_by_id: Vec<i64>,
    pub sites_checked_by_id: Vec<i64>,
    pub fire_given_by_id: Vec<i64>,
    pub ties_by_id: Vec<i64>,
    pub companions_by_id: Vec<i64>,
    pub gift_kcal_given_by_id: Vec<i64>,
    pub gift_kcal_received_by_id: Vec<i64>,
    pub gift_wood_given_by_id: Vec<i64>,
    pub gift_wood_received_by_id: Vec<i64>,
    pub refusals_made_by_id: Vec<i64>,
    pub refusals_met_by_id: Vec<i64>,
    pub campfire_burned_wood: i64,
    pub fire_lit_hours: i64,
    pub store_kcal_by_id: Vec<i64>,
    pub store_target_by_id: Vec<i64>,
    pub crop_berries_kcal: i64,
    pub crop_nuts_kcal: i64,
    pub lost_berries_kcal: i64,
    pub lost_nuts_kcal: i64,
    pub overflow_berries_kcal: i64,
    pub overflow_nuts_kcal: i64,
    pub fish_grown_kcal: i64,
    pub stored_kcal: i64,
    pub store_spoiled_kcal: i64,
    pub eaten: EatenTotals,
    pub fire_dark_hours: i64,
    pub logs_cut: i64,
    pub axes_made: i64,
    pub axes_made_for_sale: i64,
    pub axes_sold: i64,
    pub axes_worn_out: i64,
    pub member_minutes: i64,
    pub hut_whole_minutes: i64,
    pub hut_sleep_minutes: i64,
    pub huts_whole: i64,
    pub cut_seconds_by_id: Vec<i64>,
    pub make_seconds_by_id: Vec<i64>,
    pub logs_cut_by_id: Vec<i64>,
    pub axes_made_by_id: Vec<i64>,
    pub axes_sold_by_id: Vec<i64>,
    pub axes_bought_by_id: Vec<i64>,
    pub craft_by_id: Vec<i32>,
    pub ideas_by_id: Vec<u32>,
    pub known_by_id: Vec<u32>,
    pub practiced_by_id: Vec<i64>,
    pub attempts_by_technique: Vec<i64>,
    pub breaks_by_technique: Vec<i64>,
    pub axes_made_by_technique: Vec<i64>,
    pub hut_logs_by_id: Vec<i32>,
}

impl DaySummary {
    /// Extends every per-person vector when a newborn joins mid-day.
    pub fn grow_for_person(&mut self, forage_rate: i32, wood_rate: i32, energy_kcal: i64) {
        self.wake_ups_by_id.push(0);
        self.drinking_ml_by_id.push(0);
        self.water_loss_ml_by_id.push(0);
        self.max_deficit_ml_by_id.push(0);
        self.end_deficit_ml_by_id.push(0);
        self.thirsty_seconds_by_id.push(0);
        self.seeking_water_seconds_by_id.push(0);
        self.drinking_seconds_by_id.push(0);
        self.end_energy_kcal.push(energy_kcal);
        self.forage_rates.push(forage_rate);
        self.wood_rates.push(wood_rate);
        self.forage_seconds_by_id.push(0);
        self.gather_seconds_by_id.push(0);
        self.walk_seconds_by_id.push(0);
        self.gathered_wood_by_id.push(0);
        self.climbed_cm_by_id.push(0);
        self.walk_kcal_by_id.push(0);
        self.places_seen_by_id.push(0);
        self.loaded_walk_seconds_by_id.push(0);
        self.sites_known_by_id.push(0);
        self.sites_checked_by_id.push(0);
        self.fire_given_by_id.push(0);
        self.ties_by_id.push(0);
        self.companions_by_id.push(0);
        self.gift_kcal_given_by_id.push(0);
        self.gift_kcal_received_by_id.push(0);
        self.gift_wood_given_by_id.push(0);
        self.gift_wood_received_by_id.push(0);
        self.refusals_made_by_id.push(0);
        self.refusals_met_by_id.push(0);
        self.store_kcal_by_id.push(0);
        self.store_target_by_id.push(0);
        self.cut_seconds_by_id.push(0);
        self.make_seconds_by_id.push(0);
        self.logs_cut_by_id.push(0);
        self.axes_made_by_id.push(0);
        self.axes_sold_by_id.push(0);
        self.axes_bought_by_id.push(0);
        self.craft_by_id.push(0);
        self.ideas_by_id.push(0);
        self.known_by_id.push(0);
        self.practiced_by_id.push(0);
        self.hut_logs_by_id.push(0);
    }
}

/// Complete per-person simulation state unifying Stages A–F.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Forager {
    pub id: usize,
    pub alive: bool,
    pub death_minute: Option<Minute>,
    pub death_second: Option<i64>,
    pub death_causes: Vec<DeathCause>,
    pub position: PointCm,
    pub hearth: PointCm,
    pub nature: PersonNature,
    pub nature_minute: Minute,
    pub birth_minute: Minute,
    pub mother_id: Option<usize>,
    pub father_id: Option<usize>,
    pub partner_id: Option<usize>,
    pub pregnancy: Option<Pregnancy>,
    pub last_fed_minute: i64,
    pub child_kg: Kg,
    pub water_deficit_ml: Ml,
    pub water_base_remainder: i64,
    pub water_activity_remainder: i64,
    pub water_time_remainder: i64,
    pub water_lost_ml: i64,
    pub water_drunk_ml: i64,
    pub energy_kcal: Kcal,
    pub energy_remainder: i64,
    pub energy_time_remainder: i64,
    pub hungry: bool,
    pub thirsty: bool,
    pub last_wake_minute: Minute,
    pub task: Option<TaskRecord>,
    pub memory: PersonMemory,
    pub ways: WayMemory,
    pub fish_memory: BTreeMap<i32, FishMemory>,
    pub arrival_from: Vec<i64>,
    pub leisure_minute: i64,
    pub carried: Vec<FoodLot>,
    pub store: Vec<FoodLot>,
    pub store_trip: bool,
    pub wood: Kg,
    pub short_of_wood: bool,
    pub trip_wood: Kg,
    pub trip: Option<TripGoal>,
    pub group_id: Option<usize>,
    pub joined_minute: Option<Minute>,
    pub ties: TieMap,
    pub talents: Talents,
    pub learn: Talents,
    pub experience: Vec<i64>,
    pub fade_remainder: Vec<i64>,
    pub gain_remainder: Vec<i64>,
    pub ideas: u32,
    pub known: u32,
    pub practiced_today: i64,
    pub craft_today: Vec<i64>,
    pub skills: DerivedSkills,
    pub log: i32,
    pub stone: i32,
    pub hut_id: Option<usize>,
    pub axe: Option<Axe>,
    pub spare_axe: Option<Axe>,
    pub making: Option<AxeMaking>,
    pub chop_remainder: i64,
    pub promised: bool,
    pub heard_ask: Option<HeardAsk>,
    pub axe_totals: AxeTotals,
    pub hut_sleep_minutes: i64,
    pub seconds_today: TaskSeconds,
    pub seconds_worked: TaskSeconds,
    pub heard_terms: Option<HeardTerms>,
    pub pick_remainder: i64,
    pub gather_remainder: i64,
    pub fire_hour: Option<i64>,
    pub warm: bool,
    pub fire_given: i64,
    pub warm_by_fire_minutes: i64,
    pub swap_totals: SwapTotals,
}

impl Forager {
    #[inline]
    pub const fn family(&self) -> Family {
        Family::new(self.id, self.mother_id, self.father_id)
    }

    pub fn task_actor(&self) -> TaskActor<'_> {
        let food = carried_by_food(&self.carried);
        TaskActor {
            nature: &self.nature,
            position: self.position,
            task: self.task.as_ref(),
            energy_kcal: self.energy_kcal,
            energy_remainder: self.energy_remainder,
            energy_time_remainder: self.energy_time_remainder,
            water_deficit_ml: self.water_deficit_ml,
            water_base_remainder: self.water_base_remainder,
            water_activity_remainder: self.water_activity_remainder,
            water_time_remainder: self.water_time_remainder,
            carried_wood: self.wood,
            trip_wood: self.trip_wood,
            berries_kcal: Kcal(food.berries as i32),
            nuts_kcal: Kcal(food.nuts as i32),
            fish_kcal: Kcal(food.fish as i32),
            log: self.log,
            child_kg: self.child_kg,
        }
    }

    pub fn skill_state(&self) -> SkillState {
        SkillState {
            id: self.id,
            birth_minute: self.birth_minute,
            talents: self.talents,
            learn: self.learn,
            experience: self.experience.clone(),
            fade_remainder: self.fade_remainder.clone(),
            gain_remainder: self.gain_remainder.clone(),
            ideas: self.ideas,
            known: self.known,
            practiced_today: self.practiced_today,
            craft_today: self.craft_today.clone(),
            seconds_today: self.seconds_today,
            skills: self.skills.clone(),
            openness_invent: self.nature.openness_invent,
            conscientiousness_practice: self.nature.conscientiousness_practice,
            work_per_mille: self.nature.work_per_mille,
        }
    }

    pub fn apply_skill_state(&mut self, ss: SkillState) {
        self.experience = ss.experience;
        self.fade_remainder = ss.fade_remainder;
        self.gain_remainder = ss.gain_remainder;
        self.ideas = ss.ideas;
        self.known = ss.known;
        self.practiced_today = ss.practiced_today;
        self.craft_today = ss.craft_today;
        self.seconds_today = ss.seconds_today;
        self.skills = ss.skills;
    }

    /// Lightweight [`AxeActor`] for paths that never call `plan_hut` (skips cloning place vectors).
    pub fn axe_actor_lite(&self, parent_huts: Vec<(Option<usize>, PointCm)>) -> AxeActor {
        AxeActor {
            id: self.id,
            alive: self.alive,
            position: self.position,
            hearth: self.hearth,
            group_id: self.group_id,
            hut_id: self.hut_id,
            parent_huts,
            nature: self.nature,
            experience: self.experience.clone(),
            ideas: self.ideas,
            known: self.known,
            proficiency: self.skills.proficiency.clone(),
            stone: self.stone,
            wood: self.wood,
            log: self.log,
            chop_remainder: self.chop_remainder,
            axe: self.axe,
            spare_axe: self.spare_axe,
            making: self.making,
            promised: self.promised,
            heard_ask: self.heard_ask,
            energy_kcal: self.energy_kcal,
            carried: self.carried.clone(),
            known_places: Vec::new(),
            place_stock: Vec::new(),
            place_logs: Vec::new(),
            seconds_today_make: self.seconds_today.make,
            seconds_worked_make: self.seconds_worked.make,
            craft_today: self.craft_today.clone(),
            axe_totals: self.axe_totals,
        }
    }

    pub fn axe_actor(&self, parent_huts: Vec<(Option<usize>, PointCm)>) -> AxeActor {
        AxeActor {
            id: self.id,
            alive: self.alive,
            position: self.position,
            hearth: self.hearth,
            group_id: self.group_id,
            hut_id: self.hut_id,
            parent_huts,
            nature: self.nature,
            experience: self.experience.clone(),
            ideas: self.ideas,
            known: self.known,
            proficiency: self.skills.proficiency.clone(),
            stone: self.stone,
            wood: self.wood,
            log: self.log,
            chop_remainder: self.chop_remainder,
            axe: self.axe,
            spare_axe: self.spare_axe,
            making: self.making,
            promised: self.promised,
            heard_ask: self.heard_ask,
            energy_kcal: self.energy_kcal,
            carried: self.carried.clone(),
            known_places: self.memory.known_places.clone(),
            place_stock: self.memory.place_stock.clone(),
            place_logs: self.memory.place_logs.clone(),
            seconds_today_make: self.seconds_today.make,
            seconds_worked_make: self.seconds_worked.make,
            craft_today: self.craft_today.clone(),
            axe_totals: self.axe_totals,
        }
    }

    pub fn apply_axe_actor(&mut self, actor: AxeActor) {
        self.experience = actor.experience;
        self.ideas = actor.ideas;
        self.known = actor.known;
        self.skills.proficiency = actor.proficiency;
        self.stone = actor.stone;
        self.wood = actor.wood;
        self.log = actor.log;
        self.chop_remainder = actor.chop_remainder;
        self.axe = actor.axe;
        self.spare_axe = actor.spare_axe;
        self.making = actor.making;
        self.promised = actor.promised;
        self.heard_ask = actor.heard_ask;
        self.energy_kcal = actor.energy_kcal;
        self.carried = actor.carried;
        self.seconds_today.make = actor.seconds_today_make;
        self.seconds_worked.make = actor.seconds_worked_make;
        self.craft_today = actor.craft_today;
        self.axe_totals = actor.axe_totals;
    }

    pub fn trader_state(&self) -> TraderState {
        TraderState {
            id: self.id,
            alive: self.alive,
            position: self.position,
            group_id: self.group_id,
            wood: self.wood,
            wood_stock_target: self.nature.wood_stock_target,
            forage_rate: self.skills.forage_rate,
            wood_rate: self.skills.wood_rate,
            reserve_max_kcal: self.nature.reserve_max_kcal,
            energy_kcal: self.energy_kcal,
            carried: self.carried.clone(),
            seller_share_input: self.nature.seller_share_input,
            heard_terms: self.heard_terms,
            swap_totals: self.swap_totals,
        }
    }

    pub fn tie_person(&self) -> TiePerson {
        TiePerson {
            id: self.id,
            alive: self.alive,
            sex: self.nature.sex,
            birth_minute: self.birth_minute,
            partner_id: self.partner_id,
            position: self.position,
            task: self.task.clone(),
            energy_kcal: self.energy_kcal,
            hungry: self.hungry,
            reserve_max_kcal: self.nature.reserve_max_kcal,
            satiation_kcal: self.nature.satiation_kcal,
            carried: self.carried.clone(),
            wood: self.wood,
            wood_stock_target: self.nature.wood_stock_target,
            forage_rate: self.skills.forage_rate,
            wood_rate: self.skills.wood_rate,
            give_goodwill_per_mille: self.nature.give_goodwill_per_mille,
            ties: self.ties.clone(),
        }
    }

    pub fn apply_tie_person(&mut self, tp: TiePerson) {
        self.partner_id = tp.partner_id;
        self.energy_kcal = tp.energy_kcal;
        self.carried = tp.carried;
        self.wood = tp.wood;
        self.ties = tp.ties;
    }

    pub fn social_member(&self) -> SocialMember {
        SocialMember {
            id: self.id,
            alive: self.alive,
            position: self.position,
            hearth: self.hearth,
            group_id: self.group_id,
            joined_minute: self.joined_minute,
            wood: self.wood,
            known_flags: self.memory.known_flags.clone(),
            met_minute: self.memory.met_minute.clone(),
            met_position: self.memory.met_position.clone(),
            knowledge: Arc::clone(&self.memory.knowledge),
        }
    }

    pub fn apply_social_member(&mut self, m: SocialMember) {
        self.hearth = m.hearth;
        self.group_id = m.group_id;
        self.joined_minute = m.joined_minute;
        self.wood = m.wood;
        self.memory.known_flags = m.known_flags;
    }
}

/// Complete mutable world state of a running valley simulation.
#[derive(Debug, Clone)]
pub struct ValleyState {
    pub founder_metrics: [SexMetrics; 2],
    pub config: ValleyConfig,
    /// Immutable generated layout shared across `clone_valley` snapshots.
    pub layout: Arc<ValleyLayout>,
    /// Immutable navigation map shared across `clone_valley` snapshots.
    pub nav: Arc<NavMap>,
    /// Precomputed place ground heights (immutable per layout).
    pub place_heights: Arc<Vec<i32>>,
    /// Precomputed lowest walkable triangle holding each place (`-1` if none).
    pub place_triangles: Arc<Vec<i32>>,
    /// Precomputed 24×24 food place grid (immutable per layout).
    pub food_grid: Arc<PlaceGrid>,
    /// Precomputed indices of wood stands and stone outcrops for fast `plan_hut_ref`.
    pub wood_stand_ids: Arc<Vec<u32>>,
    pub outcrop_ids: Arc<Vec<u32>>,
    pub minute: Minute,
    pub queue: WakeQueue,
    pub routes: BTreeMap<usize, Route>,
    pub body_routes: BTreeMap<usize, BodyRoute>,
    pub route_paths: BTreeMap<usize, RoutePath>,
    /// Monotonic route ID counter so active maps stay tiny (~40 entries) with zero unbounded growth.
    pub next_route_id: usize,
    pub people_index: PeopleIndex,
    pub last_interval: Vec<ValleyEvent>,
    pub water_withdrawals: BTreeMap<i32, i64>,
    pub fish: Vec<FishStock>,
    pub fish_kcal: i64,
    pub food_stock: Vec<i32>,
    pub wood_stock: Vec<i32>,
    pub log_stock: Vec<i32>,
    pub felled_minute: Vec<Option<Minute>>,
    pub log_regrowth: BTreeMap<usize, Vec<Minute>>,
    pub stone_stock: Vec<i32>,
    pub foragers: Vec<Forager>,
    pub groups: Vec<Group>,
    pub huts: Vec<Hut>,
    pub totals: ValleyTotals,
    pub harvest: Harvest,
    pub event_days: Vec<Vec<ValleyEvent>>,
    /// When false, skips retaining `last_interval` and `event_days` (daily summaries/totals remain exact).
    pub record_events: bool,
    pub days: Vec<DaySummary>,
    pub today: DaySummary,
}

impl ValleyState {
    pub(crate) fn presences(&self) -> Vec<PersonPresence<'_>> {
        self.foragers
            .iter()
            .map(|p| PersonPresence {
                id: p.id,
                alive: p.alive,
                position: p.position,
                task: p.task.as_ref(),
                water_deficit_ml: p.water_deficit_ml,
                urgent_thirst_ml: p.nature.thirst_thresholds.urgent,
            })
            .collect()
    }

    pub(crate) fn parent_huts(&self, id: usize) -> Vec<(Option<usize>, PointCm)> {
        let p = &self.foragers[id];
        if p.mother_id.is_none() && p.father_id.is_none() {
            return Vec::new();
        }
        parents_at_hearth(&self.foragers, p)
            .into_iter()
            .map(|pid| (self.foragers[pid].hut_id, self.foragers[pid].hearth))
            .collect()
    }

    pub(crate) fn sheltered_at(&self, id: usize) -> bool {
        let p = &self.foragers[id];
        let parents = self.parent_huts(id);
        sheltered_at(
            &self.config,
            &self.huts,
            p.position,
            p.hearth,
            p.hut_id,
            &parents,
        )
    }

    pub(crate) fn hut_whole(&self, id: usize) -> bool {
        let p = &self.foragers[id];
        let parents = self.parent_huts(id);
        hut_whole(&self.config, &self.huts, p.hut_id, p.hearth, &parents)
    }

    pub(crate) fn dependent_children(&self, id: usize) -> Vec<crate::stores::DependentChild> {
        dependent_children_of(self, id)
    }

    pub(crate) fn axe_world_totals(&self) -> AxeWorldTotals {
        AxeWorldTotals {
            stones_worked: self.totals.stones_worked,
            axe_wood: self.totals.axe_wood,
            axes_made: self.totals.axes_made,
            axes_worn_out: self.totals.axes_worn_out,
            logs_cut: self.totals.logs_cut,
            fellen_wood: self.totals.fellen_wood,
            axe_sales: self.totals.axe_sales,
            axe_sales_kcal: self.totals.axe_sales_kcal,
        }
    }

    pub(crate) fn apply_axe_world_totals(&mut self, wt: AxeWorldTotals) {
        self.totals.stones_worked = wt.stones_worked;
        self.totals.axe_wood = wt.axe_wood;
        self.totals.axes_made = wt.axes_made;
        self.totals.axes_worn_out = wt.axes_worn_out;
        self.totals.logs_cut = wt.logs_cut;
        self.totals.fellen_wood = wt.fellen_wood;
        self.totals.axe_sales = wt.axe_sales;
        self.totals.axe_sales_kcal = wt.axe_sales_kcal;
    }

    pub(crate) fn axe_book(&self) -> AxeBook {
        let mut attempts = [0i64; 3];
        let mut breaks = [0i64; 3];
        for (i, a) in attempts.iter_mut().enumerate() {
            *a = self
                .today
                .attempts_by_technique
                .get(i)
                .copied()
                .unwrap_or(0);
        }
        for (i, b) in breaks.iter_mut().enumerate() {
            *b = self.today.breaks_by_technique.get(i).copied().unwrap_or(0);
        }
        AxeBook {
            world: self.axe_world_totals(),
            day: AxeDayTotals {
                attempts_by_technique: attempts,
                breaks_by_technique: breaks,
            },
        }
    }

    pub(crate) fn apply_axe_book(&mut self, book: AxeBook) {
        self.apply_axe_world_totals(book.world);
        for (i, slot) in self.today.attempts_by_technique.iter_mut().enumerate() {
            if i < 3 {
                *slot = book.day.attempts_by_technique[i];
            }
        }
        for (i, slot) in self.today.breaks_by_technique.iter_mut().enumerate() {
            if i < 3 {
                *slot = book.day.breaks_by_technique[i];
            }
        }
    }

    pub(crate) fn tie_people(&self) -> Vec<TiePerson> {
        self.foragers.iter().map(Forager::tie_person).collect()
    }

    pub(crate) fn apply_tie_people(&mut self, people: Vec<TiePerson>) {
        for (p, tp) in self.foragers.iter_mut().zip(people) {
            p.apply_tie_person(tp);
        }
    }

    pub(crate) fn tie_day_totals(&self) -> TieDayTotals {
        TieDayTotals {
            refusals_made_by_id: self.today.refusals_made_by_id.clone(),
            refusals_met_by_id: self.today.refusals_met_by_id.clone(),
            gift_kcal_given_by_id: self.today.gift_kcal_given_by_id.clone(),
            gift_kcal_received_by_id: self.today.gift_kcal_received_by_id.clone(),
            gift_wood_given_by_id: self.today.gift_wood_given_by_id.clone(),
            gift_wood_received_by_id: self.today.gift_wood_received_by_id.clone(),
            pairings: self.today.pairings,
            eaten: self.today.eaten,
        }
    }

    pub(crate) fn apply_tie_day_totals(&mut self, td: TieDayTotals) {
        self.today.refusals_made_by_id = td.refusals_made_by_id;
        self.today.refusals_met_by_id = td.refusals_met_by_id;
        self.today.gift_kcal_given_by_id = td.gift_kcal_given_by_id;
        self.today.gift_kcal_received_by_id = td.gift_kcal_received_by_id;
        self.today.gift_wood_given_by_id = td.gift_wood_given_by_id;
        self.today.gift_wood_received_by_id = td.gift_wood_received_by_id;
        self.today.pairings = td.pairings;
        self.today.eaten = td.eaten;
    }

    pub(crate) fn social_members(&self) -> Vec<SocialMember> {
        self.foragers.iter().map(Forager::social_member).collect()
    }

    pub(crate) fn apply_social_members(&mut self, members: Vec<SocialMember>) {
        for (p, m) in self.foragers.iter_mut().zip(members) {
            p.apply_social_member(m);
        }
    }

    /// Builds a read-only [`ForagerView`] strictly scoped to what person `id` knows, feels, and
    /// observes at `minute`. Enforces Principle #2 so `decide_task` never touches `&ValleyState`.
    pub fn local_view_of(&self, id: usize, minute: Minute) -> ForagerView<'_> {
        let person = &self.foragers[id];
        let children = dependent_children_of(self, id);
        let store_target_kcal = family_store_target(
            &self.config,
            person.nature.weight_kg,
            person.nature.traits.conscientiousness,
            person.nature.pregnant,
            &children,
            minute,
        );
        let fam_day = family_day_kcal(
            &self.config,
            person.nature.pregnant,
            &children,
            minute,
            false,
            false,
        );
        let speed = walk_speed(&self.config, person);
        let parent_huts = self.parent_huts(id);
        let (hut_plan, hut_plan_with_spare) =
            if person.group_id.is_some() && person.nature.work_per_mille.0 >= 1_000 {
                let is_whole = self.hut_whole(id);
                let has_spare_only = person.axe.is_none() && person.spare_axe.is_some();
                if is_whole && !person.promised && !has_spare_only {
                    (None, None)
                } else {
                    let hut_ref = crate::axes::AxeActorRef {
                        position: person.position,
                        hearth: person.hearth,
                        group_id: person.group_id,
                        hut_id: if !is_whole { None } else { person.hut_id },
                        parent_huts: &parent_huts,
                        nature: &person.nature,
                        known: person.known,
                        proficiency: &person.skills.proficiency,
                        stone: person.stone,
                        wood: person.wood,
                        axe: person.axe,
                        making: person.making,
                        promised: person.promised,
                        heard_ask: person.heard_ask,
                        carried: &person.carried,
                        known_places: &person.memory.known_places,
                        place_stock: &person.memory.place_stock,
                        place_logs: &person.memory.place_logs,
                    };
                    let hut_plan = if !is_whole || person.promised {
                        crate::axes::plan_hut_ref(
                            &self.config,
                            &self.layout.places,
                            Some(&self.wood_stand_ids),
                            Some(&self.outcrop_ids),
                            &self.huts,
                            &hut_ref,
                            minute,
                            speed,
                        )
                    } else {
                        None
                    };
                    let hut_plan_with_spare = if has_spare_only {
                        let spare_ref = crate::axes::AxeActorRef {
                            axe: person.spare_axe,
                            ..hut_ref
                        };
                        if !is_whole || spare_ref.promised {
                            crate::axes::plan_hut_ref(
                                &self.config,
                                &self.layout.places,
                                Some(&self.wood_stand_ids),
                                Some(&self.outcrop_ids),
                                &self.huts,
                                &spare_ref,
                                minute,
                                speed,
                            )
                        } else {
                            None
                        }
                    } else {
                        hut_plan
                    };
                    (hut_plan, hut_plan_with_spare)
                }
            } else {
                (None, None)
            };
        let (seen_company, known_flags) = if person.group_id.is_none() {
            let seen_company: Vec<(usize, PointCm)> = person
                .memory
                .met_position
                .iter()
                .enumerate()
                .filter_map(|(oid, opt_pt)| {
                    let pt = (*opt_pt)?;
                    if person.memory.seen_minute.get(oid).copied() == Some(minute.0)
                        && self.foragers.get(oid).is_some_and(|o| o.alive)
                    {
                        Some((oid, pt))
                    } else {
                        None
                    }
                })
                .collect();
            let known_flags: Vec<(usize, PointCm)> = person
                .memory
                .known_flags
                .iter()
                .filter_map(|&gid| {
                    let g = self.groups.get(gid)?;
                    g.dissolved_minute.is_none().then_some((g.id, g.flag))
                })
                .collect();
            (seen_company, known_flags)
        } else {
            (Vec::new(), Vec::new())
        };

        ForagerView::new(
            &self.config,
            minute,
            person,
            &self.nav,
            &self.layout.places,
            &self.place_heights,
            &self.food_grid,
            store_target_kcal,
            fam_day,
            can_walk(&self.config, person),
            milk_only(&self.config, person, minute),
            hut_plan,
            hut_plan_with_spare,
            parent_huts,
            seen_company,
            known_flags,
        )
        .with_place_triangles(&self.place_triangles)
    }

    /// Updates `self.people_index.person_chunk` in place without allocating a `presences` `Vec`.
    pub fn locate_people_in_place(&mut self, minute: Minute) {
        let nav = &self.nav;
        let routes = &self.route_paths;
        let foragers = &self.foragers;
        let index = &mut self.people_index;
        crate::perception::locate_people_iter_map(
            index,
            nav,
            foragers.iter().map(|p| PersonPresence {
                id: p.id,
                alive: p.alive,
                position: p.position,
                task: p.task.as_ref(),
                water_deficit_ml: p.water_deficit_ml,
                urgent_thirst_ml: p.nature.thirst_thresholds.urgent,
            }),
            routes,
            minute,
        );
    }

    /// Releases heavy shoreline clip geometry retained only for initial map rendering.
    pub fn release_shore_geometry(&mut self) {
        Arc::make_mut(&mut self.layout).terrain.water.shore = None;
    }

    /// Releases full terrain and shoreline geometry after renderer backgrounds have been baked.
    pub fn release_render_geometry(&mut self) {
        Arc::make_mut(&mut self.layout).terrain = crate::terrain::Terrain::empty();
    }

    /// Ensures the person's chunk occupancy index matches their current positions at `minute`.
    pub fn reindex_people(&mut self, minute: Minute) {
        self.locate_people_in_place(minute);
    }
}

fn sum_slice(values: &[i32], from: usize, to: usize) -> i64 {
    values[from..to].iter().map(|&v| i64::from(v)).sum()
}

fn food_stocks(food_stock: &[i32], layout: &ValleyLayout) -> (i64, i64) {
    let bush_count = layout.bushes.count;
    (
        sum_slice(food_stock, 0, bush_count),
        sum_slice(food_stock, bush_count, food_stock.len()),
    )
}

fn places_known(person: &Forager) -> i64 {
    person
        .memory
        .known_places
        .iter()
        .filter(|&&m| m >= 0)
        .count() as i64
}

fn group_counts(foragers: &[Forager], groups: &[Group]) -> (i64, i64) {
    let standing = groups
        .iter()
        .filter(|g| g.dissolved_minute.is_none())
        .count() as i64;
    let loners = foragers
        .iter()
        .filter(|f| f.alive && f.group_id.is_none())
        .count() as i64;
    (standing, loners)
}

fn huts_whole_now(config: &ValleyConfig, foragers: &[Forager], huts: &[Hut]) -> i64 {
    foragers
        .iter()
        .filter(|f| {
            if !f.alive || f.group_id.is_none() {
                return false;
            }
            let parents: Vec<(Option<usize>, PointCm)> = parents_at_hearth(foragers, f)
                .into_iter()
                .map(|pid| (foragers[pid].hut_id, foragers[pid].hearth))
                .collect();
            hut_whole(config, huts, f.hut_id, f.hearth, &parents)
        })
        .count() as i64
}

fn hut_logs_by_id(foragers: &[Forager], huts: &[Hut]) -> Vec<i32> {
    foragers
        .iter()
        .map(|f| f.hut_id.map_or(0, |hid| huts[hid].logs))
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn empty_day(
    day: i64,
    config: &ValleyConfig,
    layout: &ValleyLayout,
    foragers: &[Forager],
    food_stock: &[i32],
    wood_stock: &[i32],
    fish_kcal: i64,
    groups: &[Group],
    huts: &[Hut],
) -> DaySummary {
    let n = foragers.len();
    let (bush_stock_kcal, hazel_stock_kcal) = food_stocks(food_stock, layout);
    let (groups_standing, loners) = group_counts(foragers, groups);
    let seen: Vec<i64> = foragers.iter().map(places_known).collect();
    DaySummary {
        day,
        births: 0,
        pairings: 0,
        conceptions: 0,
        illness_deaths: 0,
        nursed_kcal: 0,
        pregnancy_kcal: 0,
        carried_minutes: 0,
        living_by_age: [0; 4],
        pregnant: 0,
        paired: 0,
        wake_ups_by_id: vec![0; n],
        drinking_ml_by_id: vec![0; n],
        water_loss_ml_by_id: vec![0; n],
        max_deficit_ml_by_id: foragers
            .iter()
            .map(|p| i64::from(p.water_deficit_ml.0))
            .collect(),
        end_deficit_ml_by_id: foragers
            .iter()
            .map(|p| i64::from(p.water_deficit_ml.0))
            .collect(),
        thirsty_seconds_by_id: vec![0; n],
        seeking_water_seconds_by_id: vec![0; n],
        drinking_seconds_by_id: vec![0; n],
        dehydration_deaths: 0,
        starvation_deaths: 0,
        fish_catch_by_body: BTreeMap::new(),
        seconds: DaySeconds::default(),
        gathered_kcal: 0,
        spent_kcal: 0,
        alive: foragers.iter().filter(|f| f.alive).count() as i64,
        deaths: 0,
        bush_stock_kcal,
        hazel_stock_kcal,
        fish_kcal,
        gathered_berries_kcal: 0,
        gathered_nuts_kcal: 0,
        gathered_fish_kcal: 0,
        wood_stock: sum_slice(wood_stock, 0, wood_stock.len()),
        end_energy_kcal: foragers
            .iter()
            .map(|p| i64::from(p.energy_kcal.0))
            .collect(),
        spoiled_kcal: 0,
        carried_kcal: foragers.iter().map(|p| carried_kcal(&p.carried)).sum(),
        gathered_wood: 0,
        burned_wood: 0,
        sleep_minutes: 0,
        cold_sleep_minutes: 0,
        swaps: 0,
        quotes: 0,
        swapped_wood: 0,
        swapped_kcal: 0,
        forage_rates: foragers.iter().map(|p| p.skills.forage_rate).collect(),
        wood_rates: foragers.iter().map(|p| p.skills.wood_rate).collect(),
        forage_seconds_by_id: vec![0; n],
        gather_seconds_by_id: vec![0; n],
        walk_seconds_by_id: vec![0; n],
        gathered_wood_by_id: vec![0; n],
        climbed_cm_by_id: vec![0; n],
        walk_kcal_by_id: vec![0; n],
        groups_standing,
        loners,
        foundings: 0,
        joinings: 0,
        dissolutions: 0,
        places_seen_by_id: seen.clone(),
        loaded_walk_seconds_by_id: vec![0; n],
        sites_known_by_id: seen,
        sites_checked_by_id: vec![0; n],
        fire_given_by_id: vec![0; n],
        ties_by_id: vec![0; n],
        companions_by_id: vec![0; n],
        gift_kcal_given_by_id: vec![0; n],
        gift_kcal_received_by_id: vec![0; n],
        gift_wood_given_by_id: vec![0; n],
        gift_wood_received_by_id: vec![0; n],
        refusals_made_by_id: vec![0; n],
        refusals_met_by_id: vec![0; n],
        campfire_burned_wood: 0,
        fire_lit_hours: 0,
        store_kcal_by_id: foragers.iter().map(|p| store_kcal(&p.store)).collect(),
        store_target_by_id: vec![0; n],
        crop_berries_kcal: 0,
        crop_nuts_kcal: 0,
        lost_berries_kcal: 0,
        lost_nuts_kcal: 0,
        overflow_berries_kcal: 0,
        overflow_nuts_kcal: 0,
        fish_grown_kcal: 0,
        stored_kcal: foragers.iter().map(|p| store_kcal(&p.store)).sum(),
        store_spoiled_kcal: 0,
        eaten: EatenTotals::default(),
        fire_dark_hours: 0,
        logs_cut: 0,
        axes_made: 0,
        axes_made_for_sale: 0,
        axes_sold: 0,
        axes_worn_out: 0,
        member_minutes: 0,
        hut_whole_minutes: 0,
        hut_sleep_minutes: 0,
        huts_whole: huts_whole_now(config, foragers, huts),
        cut_seconds_by_id: vec![0; n],
        make_seconds_by_id: vec![0; n],
        logs_cut_by_id: vec![0; n],
        axes_made_by_id: vec![0; n],
        axes_sold_by_id: vec![0; n],
        axes_bought_by_id: vec![0; n],
        craft_by_id: foragers.iter().map(|p| p.skills.craft_skill).collect(),
        ideas_by_id: foragers.iter().map(|p| p.ideas).collect(),
        known_by_id: foragers.iter().map(|p| p.known).collect(),
        practiced_by_id: vec![0; n],
        attempts_by_technique: vec![0; config.axe_techniques.len()],
        breaks_by_technique: vec![0; config.axe_techniques.len()],
        axes_made_by_technique: vec![0; config.axe_techniques.len()],
        hut_logs_by_id: hut_logs_by_id(foragers, huts),
    }
}

/// Measures the portion of person `id`'s active task falling within `state.today`.
pub fn measure_task(state: &mut ValleyState, id: usize, minute: Minute) {
    let Some(task) = state.foragers[id].task.as_ref() else {
        return;
    };
    let from = task
        .start_minute
        .max(Minute(state.today.day * MINUTES_PER_DAY));
    let to = minute.min(task.end_minute);
    if to <= from {
        return;
    }
    let before = energy_at_map(task, from, Some(&state.body_routes));
    let after = energy_at_map(task, to, Some(&state.body_routes));
    let wet_before = water_at_map(task, from, Some(&state.body_routes));
    let wet_after = water_at_map(task, to, Some(&state.body_routes));
    let spent = i64::from(before.kcal.0.max(0)) - i64::from(after.kcal.0.max(0));
    let minutes = to.0 - from.0;
    let seconds = minutes * 60;
    state.today.spent_kcal += spent;
    state.today.water_loss_ml_by_id[id] += i64::from(wet_after.loss.0 - wet_before.loss.0);
    state.today.drinking_ml_by_id[id] += i64::from(wet_after.drink.0 - wet_before.drink.0);
    state.today.max_deficit_ml_by_id[id] = state.today.max_deficit_ml_by_id[id]
        .max(i64::from(wet_before.ml.0))
        .max(i64::from(wet_after.ml.0));

    match task.kind {
        TaskKind::Pick | TaskKind::Nuts | TaskKind::Fish | TaskKind::Store => {
            state.today.seconds.forage += seconds;
            state.today.forage_seconds_by_id[id] += seconds;
        }
        TaskKind::Drink | TaskKind::EatStore | TaskKind::Carried | TaskKind::Rest => {
            state.today.seconds.rest += seconds;
        }
        TaskKind::Walk => {
            state.today.seconds.walk += seconds;
            state.today.walk_seconds_by_id[id] += seconds;
            state.today.walk_kcal_by_id[id] += spent;
        }
        TaskKind::Gather => {
            state.today.seconds.gather += seconds;
            state.today.gather_seconds_by_id[id] += seconds;
        }
        TaskKind::Cut => {
            state.today.seconds.cut += seconds;
            state.today.cut_seconds_by_id[id] += seconds;
        }
        TaskKind::Make => {
            state.today.seconds.make += seconds;
            state.today.make_seconds_by_id[id] += seconds;
        }
        TaskKind::Sleep => {
            state.today.seconds.sleep += seconds;
        }
    }
    if task.group_id.is_some() {
        state.today.member_minutes += minutes;
    }
    if task.whole_hut == Some(true) {
        state.today.hut_whole_minutes += minutes;
    }
    if task.reason == crate::tasks::ActionReason::SeekingWater {
        state.today.seeking_water_seconds_by_id[id] += seconds;
    }
    if task.kind == TaskKind::Drink {
        state.today.drinking_seconds_by_id[id] += seconds;
    }
    if task.kind == TaskKind::Sleep {
        state.today.sleep_minutes += minutes;
        let cold_rate = state.foragers[id].nature.rates.cold_sleep_kcal_per_hour;
        let hut_rate = state.foragers[id].nature.rates.hut_sleep_kcal_per_hour;
        let warm_rate = state.foragers[id].nature.rates.sleep_kcal_per_hour;
        let mut cursor = from.0;
        let mut rate = task.energy_per_hour;
        let mut add = |until: i64, current_rate: Kcal| {
            if current_rate == cold_rate {
                state.today.cold_sleep_minutes += until - cursor;
            }
            if current_rate == hut_rate || current_rate == warm_rate {
                state.today.hut_sleep_minutes += until - cursor;
            }
            cursor = until;
        };
        for change in &task.rate_changes {
            if change.minute <= from {
                rate = change.energy_per_hour;
                continue;
            }
            if change.minute >= to {
                break;
            }
            add(change.minute.0, rate);
            rate = change.energy_per_hour;
        }
        add(to.0, rate);
    }
}

/// Creates a validated valley at minute 0, discarding heavy shoreline clip geometry used only for rendering.
pub fn create_valley(config: ValleyConfig) -> Result<ValleyState, LayoutError> {
    create_valley_with_shore(config, false)
}

/// Creates a validated valley at minute 0, optionally retaining `layout.terrain.water.shore` for renderers.
pub fn create_valley_with_shore(
    config: ValleyConfig,
    retain_shore: bool,
) -> Result<ValleyState, LayoutError> {
    config
        .validate()
        .map_err(|errs| LayoutError(errs.join("; ")))?;
    let mut layout = generate_layout(&config)?;
    let nav = nav_from_layout_take(&config, &mut layout);
    if !retain_shore {
        layout.terrain.water.shore = None;
    }
    let place_heights = build_place_heights(&nav, &layout.places);
    let place_triangles: Vec<i32> = (0..layout.places.count)
        .map(|id| {
            crate::routes::walkable_triangle(
                &nav.mesh,
                None,
                crate::units::PointCm::new(
                    crate::units::Cm(layout.places.x[id]),
                    crate::units::Cm(layout.places.y[id]),
                ),
            )
            .map_or(-1, |t| t as i32)
        })
        .collect();
    let food_grid = build_food_place_grid(&layout.places);

    let place_count = layout.places.count;
    let mut food_stock = vec![0i32; place_count];
    let mut wood_stock = vec![0i32; place_count];
    let mut log_stock = vec![0i32; place_count];
    let felled_minute = vec![None; place_count];
    let mut stone_stock = vec![0i32; place_count];
    let mut wood_stand_ids = Vec::new();
    let mut outcrop_ids = Vec::new();
    for id in 0..place_count {
        match layout.places.kind[id] {
            PlaceKind::BerryThicket => wood_stock[id] = config.berry_thicket_wood_kg.0,
            PlaceKind::WoodStand => {
                wood_stock[id] = config.stand_wood_kg.0;
                log_stock[id] = config.stand_logs;
                wood_stand_ids.push(id as u32);
            }
            PlaceKind::StoneOutcrop => {
                stone_stock[id] = config.outcrop_stones;
                outcrop_ids.push(id as u32);
            }
            PlaceKind::HazelThicket => {}
        }
    }

    let mut fish = Vec::with_capacity(layout.terrain.water.bodies.len());
    let mut fish_kcal = 0i64;
    for body in &layout.terrain.water.bodies {
        let cap = fish_capacity(
            body.area_m2,
            i64::from(config.fish_min_area_m2),
            i64::from(config.fish_kg_per_hectare),
            i64::from(config.fish_kcal_per_kg.0),
        )
        .map_err(LayoutError)?;
        fish_kcal += cap;
        fish.push(FishStock {
            body_id: body.id,
            capacity: cap,
            stock: cap,
            remainder: 0,
            grown: 0,
            caught: 0,
        });
    }
    if !retain_shore {
        layout.terrain = crate::terrain::Terrain::empty();
    }

    let births = draw_birth_minutes(&config);
    let ages: Vec<i32> = births
        .iter()
        .map(|&birth| age_milli(&config, birth, Minute::ZERO))
        .collect();
    let natures = draw_natures(&config, &ages)?;
    let talents = draw_talents(&config);
    let founder_count = config.founders.max(0) as usize;
    let mut foragers = Vec::with_capacity(founder_count);
    for id in 0..founder_count {
        let hearth = layout.hearths[id];
        let fs = founder_skills(
            &config,
            talents[id].talents,
            u32::from(talents[id].known),
            natures[id].work_per_mille,
        );
        let skills = person_skills(
            &config,
            talents[id].talents,
            fs.state,
            u32::from(talents[id].known),
            natures[id].work_per_mille,
        );
        let initial_energy = natures[id].initial_reserve_kcal;
        foragers.push(new_person(
            &config,
            &layout,
            &nav,
            NewPersonParams {
                id,
                count: founder_count,
                nature: natures[id],
                skills,
                hearth,
                at: hearth,
                energy_kcal: initial_energy,
                water_deficit_ml: config.initial_water_deficit_ml,
                birth_minute: births[id],
                mother_id: None,
                father_id: None,
                minute: Minute::ZERO,
            },
        ));
    }

    let mut members: Vec<SocialMember> = foragers.iter().map(Forager::social_member).collect();
    let groups = starting_groups(&config, layout.camp, &mut members);
    for (f, m) in foragers.iter_mut().zip(members) {
        f.apply_social_member(m);
    }

    let mut queue = WakeQueue::new();
    for p in &foragers {
        queue.schedule(crate::clock::WakeEntry::new(
            Minute::ZERO,
            WakePhase::Person,
            p.id as u32,
            WakeKind::End,
        ));
    }
    queue.schedule(crate::clock::WakeEntry::new(
        Minute(60),
        WakePhase::World,
        0,
        WakeKind::World,
    ));

    // Thickets start bare and receive the arrival day's crop, as at midnight; wood is already full.
    let harvest = harvest_of(&config, year_of(&config, Minute::ZERO));
    let mut stocks = PlaceStocks {
        food_stock,
        wood_stock,
        log_stock,
        log_regrowth: BTreeMap::new(),
    };
    let crop = regrow_places(&config, &layout.places, &mut stocks, Minute::ZERO, None);
    food_stock = stocks.food_stock;
    wood_stock = stocks.wood_stock;
    log_stock = stocks.log_stock;

    let mut people_index = PeopleIndex::new(nav.chunk_cells, founder_count);
    for p in &foragers {
        let c = chunk_of(&nav, p.position);
        people_index.person_chunk[p.id] = c as i32;
        people_index.people_by_chunk[c].push(p.id);
    }

    let mut today = empty_day(
        0,
        &config,
        &layout,
        &foragers,
        &food_stock,
        &wood_stock,
        fish_kcal,
        &groups,
        &[],
    );
    today.crop_berries_kcal = crop.crop[0];
    today.crop_nuts_kcal = crop.crop[1];
    today.overflow_berries_kcal = crop.overflow[0];
    today.overflow_nuts_kcal = crop.overflow[1];

    let initial_kcal = sum_slice(&food_stock, 0, food_stock.len())
        + fish_kcal
        + foragers
            .iter()
            .map(|p| i64::from(p.energy_kcal.0))
            .sum::<i64>();
    let initial_wood = sum_slice(&wood_stock, 0, wood_stock.len());
    let initial_logs = sum_slice(&log_stock, 0, log_stock.len());
    let initial_stones = sum_slice(&stone_stock, 0, stone_stock.len());

    let fm = founder_metrics(&natures);
    Ok(ValleyState {
        founder_metrics: fm,
        config,
        layout: Arc::new(layout),
        nav: Arc::new(nav),
        place_heights: Arc::new(place_heights),
        place_triangles: Arc::new(place_triangles),
        food_grid: Arc::new(food_grid),
        wood_stand_ids: Arc::new(wood_stand_ids),
        outcrop_ids: Arc::new(outcrop_ids),
        minute: Minute::ZERO,
        queue,
        routes: BTreeMap::new(),
        body_routes: BTreeMap::new(),
        route_paths: BTreeMap::new(),
        next_route_id: 0,
        people_index,
        last_interval: Vec::new(),
        water_withdrawals: BTreeMap::new(),
        fish,
        fish_kcal,
        food_stock,
        wood_stock,
        log_stock,
        felled_minute,
        log_regrowth: BTreeMap::new(),
        stone_stock,
        foragers,
        groups,
        huts: Vec::new(),
        totals: ValleyTotals {
            initial_kcal,
            initial_wood,
            initial_logs,
            initial_stones,
            ..ValleyTotals::default()
        },
        harvest,
        event_days: vec![vec![ValleyEvent::Harvest(HarvestEvent {
            minute: Minute::ZERO,
            harvest,
        })]],
        record_events: true,
        days: Vec::new(),
        today,
    })
}

/// Deep-clones mutable state while sharing immutable layout, nav, and finished event days.
#[inline]
pub fn clone_valley(state: &ValleyState) -> ValleyState {
    state.clone()
}

fn record(state: &mut ValleyState, events: Vec<ValleyEvent>) {
    if !state.record_events {
        return;
    }
    state.last_interval.extend(events.iter().cloned());
    if let Some(day_log) = state.event_days.last_mut() {
        day_log.extend(events);
    }
}

fn finish_day(state: &mut ValleyState, minute: Minute) {
    let count = state.foragers.len();
    for id in 0..count {
        if state.foragers[id].alive {
            measure_task(state, id, minute);
        }
    }
    let (bush_stock_kcal, hazel_stock_kcal) = food_stocks(&state.food_stock, &state.layout);
    let (groups_standing, loners) = group_counts(&state.foragers, &state.groups);
    let seen: Vec<i64> = state.foragers.iter().map(places_known).collect();
    let store_kcal_by_id: Vec<i64> = state
        .foragers
        .iter()
        .map(|p| store_kcal(&p.store))
        .collect();
    let store_target_by_id: Vec<i64> = state
        .foragers
        .iter()
        .map(|p| {
            if !p.alive {
                return 0;
            }
            let children = children_at_home(&state.foragers, p)
                .into_iter()
                .map(|cid| {
                    let c = &state.foragers[cid];
                    crate::stores::DependentChild {
                        birth_minute: c.birth_minute,
                        weight_kg: c.nature.weight_kg,
                        work_per_mille: c.nature.work_per_mille,
                    }
                })
                .collect::<Vec<_>>();
            family_store_target(
                &state.config,
                p.nature.weight_kg,
                p.nature.traits.conscientiousness,
                p.nature.pregnant,
                &children,
                Minute(minute.0 - 1),
            )
        })
        .collect();

    let mut living_by_age = [0i64; 4];
    let mut pregnant = 0i64;
    let mut paired = 0i64;
    for p in &state.foragers {
        if !p.alive {
            continue;
        }
        let years = age_years(age_milli(
            &state.config,
            p.birth_minute,
            Minute(minute.0 - 1),
        ));
        let bucket = if years < 3 {
            0
        } else if years < 15 {
            1
        } else if years < 50 {
            2
        } else {
            3
        };
        living_by_age[bucket] += 1;
        if p.pregnancy.is_some() {
            pregnant += 1;
        }
        if p.partner_id.is_some() {
            paired += 1;
        }
    }

    let mut day = state.today.clone();
    day.end_energy_kcal = state
        .foragers
        .iter()
        .map(|p| match &p.task {
            Some(t) => i64::from(
                energy_at_map(t, minute, Some(&state.body_routes))
                    .kcal
                    .0
                    .max(0),
            ),
            None => i64::from(p.energy_kcal.0),
        })
        .collect();
    day.end_deficit_ml_by_id = state
        .foragers
        .iter()
        .map(|p| match &p.task {
            Some(t) => i64::from(water_at_map(t, minute, Some(&state.body_routes)).ml.0),
            None => i64::from(p.water_deficit_ml.0),
        })
        .collect();
    day.alive = state.foragers.iter().filter(|p| p.alive).count() as i64;
    day.carried_kcal = state
        .foragers
        .iter()
        .map(|p| carried_kcal(&p.carried))
        .sum();
    day.bush_stock_kcal = bush_stock_kcal;
    day.hazel_stock_kcal = hazel_stock_kcal;
    day.groups_standing = groups_standing;
    day.loners = loners;
    day.fish_kcal = state.fish_kcal;
    day.wood_stock = sum_slice(&state.wood_stock, 0, state.wood_stock.len());
    day.huts_whole = huts_whole_now(&state.config, &state.foragers, &state.huts);
    day.hut_logs_by_id = hut_logs_by_id(&state.foragers, &state.huts);
    day.forage_rates = state
        .foragers
        .iter()
        .map(|p| p.skills.forage_rate)
        .collect();
    day.wood_rates = state.foragers.iter().map(|p| p.skills.wood_rate).collect();
    day.craft_by_id = state
        .foragers
        .iter()
        .map(|p| p.skills.craft_skill)
        .collect();
    day.ideas_by_id = state.foragers.iter().map(|p| p.ideas).collect();
    day.known_by_id = state.foragers.iter().map(|p| p.known).collect();
    day.practiced_by_id = state.foragers.iter().map(|p| p.practiced_today).collect();
    day.sites_known_by_id = seen.clone();
    day.places_seen_by_id = seen;
    day.ties_by_id = state.foragers.iter().map(|p| p.ties.len() as i64).collect();
    day.companions_by_id = state
        .foragers
        .iter()
        .map(|p| companions_on(&p.ties, minute) as i64)
        .collect();
    day.stored_kcal = store_kcal_by_id.iter().sum();
    day.store_kcal_by_id = store_kcal_by_id;
    day.store_target_by_id = store_target_by_id;
    day.living_by_age = living_by_age;
    day.pregnant = pregnant;
    day.paired = paired;
    day.pregnancy_kcal =
        pregnant * 24 * i64::from(state.config.pregnancy_kcal_per_day.0.div_euclid(24));

    state.days.push(day);
    state.today = empty_day(
        day_of(minute),
        &state.config,
        &state.layout,
        &state.foragers,
        &state.food_stock,
        &state.wood_stock,
        state.fish_kcal,
        &state.groups,
        &state.huts,
    );
    if state.record_events {
        state.event_days.push(Vec::new());
        if state.event_days.len() > EVENT_HISTORY_DAYS {
            state.event_days.remove(0);
        }
    }
}

/// Reusable simulation workspace holding shared A* search buffers, geometry caches, and
/// lightweight per-person navigation caches across frame-by-frame or day-by-day calls.
#[derive(Debug, Clone, Default)]
pub struct ValleyWorkspace {
    pub nav: SharedNavScratch,
    pub persons: Vec<KnowledgeCache>,
}

impl ValleyWorkspace {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn for_valley(state: &ValleyState) -> Self {
        let mut ws = Self::default();
        ws.ensure_people(state.foragers.len());
        ws
    }

    #[inline]
    pub fn ensure_people(&mut self, count: usize) {
        if self.persons.len() < count {
            self.persons.resize_with(count, KnowledgeCache::default);
        }
    }
}

/// Convenience wrapper bundling a [`ValleyState`] and reusable [`ValleyWorkspace`] for frame loops.
#[derive(Debug, Clone)]
pub struct ValleyRunner {
    pub state: ValleyState,
    pub workspace: ValleyWorkspace,
}

impl ValleyRunner {
    pub fn create(config: ValleyConfig) -> Result<Self, LayoutError> {
        let state = create_valley(config)?;
        let workspace = ValleyWorkspace::for_valley(&state);
        Ok(Self { state, workspace })
    }

    pub fn from_state(state: ValleyState) -> Self {
        let workspace = ValleyWorkspace::for_valley(&state);
        Self { state, workspace }
    }

    #[inline]
    pub fn advance_to(&mut self, to_minute: Minute) {
        advance_valley_with_cache(&mut self.state, to_minute, &mut self.workspace);
    }

    #[inline]
    pub fn advance_days(&mut self, days: i64) {
        let target = Minute(self.state.minute.0 + days * MINUTES_PER_DAY);
        self.advance_to(target);
    }

    #[inline]
    pub fn digest(&self) -> ValleyDigest {
        valley_digest(&self.state)
    }

    #[inline]
    pub fn into_state(self) -> ValleyState {
        self.state
    }
}

/// Removes an active route from the sparse route maps when no living person references it anymore.
#[inline]
pub fn release_route_if_unused(state: &mut ValleyState, route_id: usize) {
    if !state.routes.contains_key(&route_id) {
        return;
    }
    let in_use = state.foragers.iter().any(|person| {
        person.task.as_ref().is_some_and(|task| {
            matches!(task.kind, TaskKind::Walk | TaskKind::Carried)
                && task.route_id == Some(route_id)
        })
    });
    if !in_use {
        state.routes.remove(&route_id);
        state.body_routes.remove(&route_id);
        state.route_paths.remove(&route_id);
    }
}

/// Removes every route no longer referenced by any active walk or ride.
/// Route IDs remain strictly monotonic via `ValleyState::next_route_id`.
pub fn release_routes(state: &mut ValleyState) {
    if state.routes.is_empty() {
        return;
    }
    let mut active = Vec::new();
    for person in &state.foragers {
        if let Some(task) = &person.task
            && matches!(task.kind, TaskKind::Walk | TaskKind::Carried)
            && let Some(rid) = task.route_id
        {
            active.push(rid);
        }
    }
    active.sort_unstable();
    active.dedup();
    state
        .routes
        .retain(|id, _| active.binary_search(id).is_ok());
    state
        .body_routes
        .retain(|id, _| active.binary_search(id).is_ok());
    state
        .route_paths
        .retain(|id, _| active.binary_search(id).is_ok());
}

/// Steps a cloned copy of `previous` forward to `to_minute` without mutating `previous`.
pub fn step_valley(previous: &ValleyState, to_minute: Minute) -> ValleyState {
    assert!(
        to_minute >= previous.minute,
        "target minute must be at or after current minute"
    );
    let mut next = clone_valley(previous);
    advance_valley(&mut next, to_minute);
    next
}

/// Advances `state` in place to `to_minute`, identical to [`step_valley`].
pub fn advance_valley(state: &mut ValleyState, to_minute: Minute) {
    let mut workspace = ValleyWorkspace::for_valley(state);
    advance_valley_with_cache(state, to_minute, &mut workspace);
}

/// Advances `state` in place to `to_minute`, reusing caller-owned search buffers and caches.
pub fn advance_valley_with_cache(
    state: &mut ValleyState,
    to_minute: Minute,
    workspace: &mut ValleyWorkspace,
) {
    assert!(
        to_minute >= state.minute,
        "target minute must be at or after current minute"
    );
    let start = state.minute;
    state.last_interval.clear();
    release_routes(state);
    if to_minute == start {
        return;
    }
    workspace.ensure_people(state.foragers.len());
    while let Some(peek) = state.queue.peek() {
        if peek.minute > to_minute {
            break;
        }
        let entry = state.queue.pop().expect("peeked entry must pop");
        assert!(entry.minute >= start, "a wake-up cannot be in the past");
        state.minute = entry.minute;
        if entry.phase == WakePhase::World {
            if minute_of_day(entry.minute) == 0 {
                finish_day(state, entry.minute);
            }
            let events = world_wake_with_workspace(state, entry.minute, workspace);
            record(state, events);
            state.queue.schedule(crate::clock::WakeEntry::new(
                Minute(entry.minute.0 + 60),
                WakePhase::World,
                0,
                WakeKind::World,
            ));
        } else {
            let arr_ok = if entry.kind == WakeKind::Arrival {
                arrival(state, entry)
            } else {
                true
            };
            if arr_ok {
                let pid = entry.id as usize;
                workspace.ensure_people(pid + 1);
                let events = person_wake_with_workspace(
                    state,
                    pid,
                    entry.minute,
                    entry.kind,
                    None,
                    workspace,
                );
                record(state, events);
            }
        }
    }
    state.minute = to_minute;
    state.reindex_people(to_minute);
}

/// Runs `state` forward by `minutes` on a cloned copy and returns the resulting state.
pub fn run_valley(state: &ValleyState, minutes: i64) -> ValleyState {
    step_valley(state, Minute(state.minute.0 + minutes))
}

/// Runs `state` forward by `days` on a cloned copy and returns the resulting state.
pub fn run_valley_days(state: &ValleyState, days: i64) -> ValleyState {
    run_valley(state, days * MINUTES_PER_DAY)
}

/// Returns the last event emitted for `id` in `state.last_interval`, if any.
pub fn last_event_of(state: &ValleyState, id: usize) -> Option<&ValleyEvent> {
    state
        .last_interval
        .iter()
        .rev()
        .find(|e| e.forager_id() == Some(id))
}

/// Helper checking whether any living person sits within `talk_radius_cm` of `pos` (re-export convenience).
#[inline]
pub fn within_talk_cm(config: &ValleyConfig, a: PointCm, b: PointCm) -> bool {
    let r = i64::from(config.talk_radius_cm.0);
    distance_sq(a, b) <= (r * r) as u64
}

/// Deterministic 64-bit FNV-1a digests over a run's daily summaries, cumulative totals, and end state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ValleyDigest {
    pub days: u64,
    pub totals: u64,
    pub combined: u64,
}

struct Fnv1a64(u64);

impl Fnv1a64 {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;

    #[inline]
    const fn new() -> Self {
        Self(Self::OFFSET)
    }

    #[inline]
    fn write_bytes(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 ^= u64::from(b);
            self.0 = self.0.wrapping_mul(Self::PRIME);
        }
    }

    #[inline]
    fn write_i32(&mut self, v: i32) {
        self.write_bytes(&v.to_le_bytes());
    }

    #[inline]
    fn write_u32(&mut self, v: u32) {
        self.write_bytes(&v.to_le_bytes());
    }

    #[inline]
    fn write_i64(&mut self, v: i64) {
        self.write_bytes(&v.to_le_bytes());
    }

    #[inline]
    fn write_u64(&mut self, v: u64) {
        self.write_bytes(&v.to_le_bytes());
    }

    #[inline]
    fn write_bool(&mut self, v: bool) {
        self.write_bytes(&[u8::from(v)]);
    }

    #[inline]
    fn write_opt_i64(&mut self, v: Option<i64>) {
        match v {
            Some(x) => {
                self.write_bool(true);
                self.write_i64(x);
            }
            None => self.write_bool(false),
        }
    }

    #[inline]
    fn write_slice_i32(&mut self, slice: &[i32]) {
        self.write_u64(slice.len() as u64);
        for &v in slice {
            self.write_i32(v);
        }
    }

    #[inline]
    fn write_slice_u32(&mut self, slice: &[u32]) {
        self.write_u64(slice.len() as u64);
        for &v in slice {
            self.write_u32(v);
        }
    }

    #[inline]
    fn write_slice_i64(&mut self, slice: &[i64]) {
        self.write_u64(slice.len() as u64);
        for &v in slice {
            self.write_i64(v);
        }
    }

    #[inline]
    const fn finish(self) -> u64 {
        self.0
    }
}

fn hash_day_summary(h: &mut Fnv1a64, d: &DaySummary) {
    h.write_i64(d.day);
    h.write_i64(d.births);
    h.write_i64(d.pairings);
    h.write_i64(d.conceptions);
    h.write_i64(d.illness_deaths);
    h.write_i64(d.nursed_kcal);
    h.write_i64(d.pregnancy_kcal);
    h.write_i64(d.carried_minutes);
    h.write_slice_i64(&d.living_by_age);
    h.write_i64(d.pregnant);
    h.write_i64(d.paired);
    h.write_slice_i64(&d.wake_ups_by_id);
    h.write_slice_i64(&d.drinking_ml_by_id);
    h.write_slice_i64(&d.water_loss_ml_by_id);
    h.write_slice_i64(&d.max_deficit_ml_by_id);
    h.write_slice_i64(&d.end_deficit_ml_by_id);
    h.write_slice_i64(&d.thirsty_seconds_by_id);
    h.write_slice_i64(&d.seeking_water_seconds_by_id);
    h.write_slice_i64(&d.drinking_seconds_by_id);
    h.write_i64(d.dehydration_deaths);
    h.write_i64(d.starvation_deaths);
    h.write_u64(d.fish_catch_by_body.len() as u64);
    for (&body, &kcal) in &d.fish_catch_by_body {
        h.write_i32(body);
        h.write_i64(kcal);
    }
    h.write_i64(d.seconds.sleep);
    h.write_i64(d.seconds.rest);
    h.write_i64(d.seconds.walk);
    h.write_i64(d.seconds.forage);
    h.write_i64(d.seconds.gather);
    h.write_i64(d.seconds.cut);
    h.write_i64(d.seconds.make);
    h.write_i64(d.gathered_kcal);
    h.write_i64(d.spent_kcal);
    h.write_i64(d.alive);
    h.write_i64(d.deaths);
    h.write_i64(d.bush_stock_kcal);
    h.write_i64(d.hazel_stock_kcal);
    h.write_i64(d.fish_kcal);
    h.write_i64(d.gathered_berries_kcal);
    h.write_i64(d.gathered_nuts_kcal);
    h.write_i64(d.gathered_fish_kcal);
    h.write_i64(d.wood_stock);
    h.write_slice_i64(&d.end_energy_kcal);
    h.write_i64(d.spoiled_kcal);
    h.write_i64(d.carried_kcal);
    h.write_i64(d.gathered_wood);
    h.write_i64(d.burned_wood);
    h.write_i64(d.sleep_minutes);
    h.write_i64(d.cold_sleep_minutes);
    h.write_i64(d.swaps);
    h.write_i64(d.quotes);
    h.write_i64(d.swapped_wood);
    h.write_i64(d.swapped_kcal);
    h.write_slice_i32(&d.forage_rates);
    h.write_slice_i32(&d.wood_rates);
    h.write_slice_i64(&d.forage_seconds_by_id);
    h.write_slice_i64(&d.gather_seconds_by_id);
    h.write_slice_i64(&d.walk_seconds_by_id);
    h.write_slice_i64(&d.gathered_wood_by_id);
    h.write_slice_i64(&d.climbed_cm_by_id);
    h.write_slice_i64(&d.walk_kcal_by_id);
    h.write_i64(d.groups_standing);
    h.write_i64(d.loners);
    h.write_i64(d.foundings);
    h.write_i64(d.joinings);
    h.write_i64(d.dissolutions);
    h.write_slice_i64(&d.places_seen_by_id);
    h.write_slice_i64(&d.loaded_walk_seconds_by_id);
    h.write_slice_i64(&d.sites_known_by_id);
    h.write_slice_i64(&d.sites_checked_by_id);
    h.write_slice_i64(&d.fire_given_by_id);
    h.write_slice_i64(&d.ties_by_id);
    h.write_slice_i64(&d.companions_by_id);
    h.write_slice_i64(&d.gift_kcal_given_by_id);
    h.write_slice_i64(&d.gift_kcal_received_by_id);
    h.write_slice_i64(&d.gift_wood_given_by_id);
    h.write_slice_i64(&d.gift_wood_received_by_id);
    h.write_slice_i64(&d.refusals_made_by_id);
    h.write_slice_i64(&d.refusals_met_by_id);
    h.write_i64(d.campfire_burned_wood);
    h.write_i64(d.fire_lit_hours);
    h.write_slice_i64(&d.store_kcal_by_id);
    h.write_slice_i64(&d.store_target_by_id);
    h.write_i64(d.crop_berries_kcal);
    h.write_i64(d.crop_nuts_kcal);
    h.write_i64(d.lost_berries_kcal);
    h.write_i64(d.lost_nuts_kcal);
    h.write_i64(d.overflow_berries_kcal);
    h.write_i64(d.overflow_nuts_kcal);
    h.write_i64(d.fish_grown_kcal);
    h.write_i64(d.stored_kcal);
    h.write_i64(d.store_spoiled_kcal);
    h.write_i64(d.eaten.eaten_berries_kcal);
    h.write_i64(d.eaten.eaten_nuts_kcal);
    h.write_i64(d.eaten.eaten_store_kcal);
    h.write_i64(d.eaten.eaten_fish_kcal);
    h.write_i64(d.fire_dark_hours);
    h.write_i64(d.logs_cut);
    h.write_i64(d.axes_made);
    h.write_i64(d.axes_made_for_sale);
    h.write_i64(d.axes_sold);
    h.write_i64(d.axes_worn_out);
    h.write_i64(d.member_minutes);
    h.write_i64(d.hut_whole_minutes);
    h.write_i64(d.hut_sleep_minutes);
    h.write_i64(d.huts_whole);
    h.write_slice_i64(&d.cut_seconds_by_id);
    h.write_slice_i64(&d.make_seconds_by_id);
    h.write_slice_i64(&d.logs_cut_by_id);
    h.write_slice_i64(&d.axes_made_by_id);
    h.write_slice_i64(&d.axes_sold_by_id);
    h.write_slice_i64(&d.axes_bought_by_id);
    h.write_slice_i32(&d.craft_by_id);
    h.write_slice_u32(&d.ideas_by_id);
    h.write_slice_u32(&d.known_by_id);
    h.write_slice_i64(&d.practiced_by_id);
    h.write_slice_i64(&d.attempts_by_technique);
    h.write_slice_i64(&d.breaks_by_technique);
    h.write_slice_i64(&d.axes_made_by_technique);
    h.write_slice_i32(&d.hut_logs_by_id);
}

fn hash_totals(h: &mut Fnv1a64, t: &ValleyTotals) {
    h.write_i64(t.wake_ups);
    h.write_i64(t.initial_kcal);
    h.write_i64(t.regrown_kcal);
    h.write_i64(t.fish_grown_kcal);
    h.write_i64(t.lost_kcal);
    h.write_i64(t.metabolized_kcal);
    h.write_i64(t.gathered_kcal);
    h.write_i64(t.spoiled_kcal);
    h.write_i64(t.initial_wood);
    h.write_i64(t.regrown_wood);
    h.write_i64(t.gathered_wood);
    h.write_i64(t.burned_wood);
    h.write_i64(t.swapped_wood);
    h.write_i64(t.swapped_kcal);
    h.write_opt_i64(t.first_swap_minute.map(|m| m.0));
    h.write_i64(t.fellen_wood);
    h.write_i64(t.initial_logs);
    h.write_i64(t.regrown_logs);
    h.write_i64(t.logs_cut);
    h.write_i64(t.rotted_logs);
    h.write_i64(t.initial_stones);
    h.write_i64(t.stones_worked);
    h.write_i64(t.axe_wood);
    h.write_u64(t.axes_made as u64);
    h.write_i64(t.axes_worn_out);
    h.write_i64(t.axe_sales);
    h.write_i64(t.axe_sales_kcal);
}

/// Computes deterministic FNV-1a digests for `state.days`, `state.totals`, and the combined end state.
pub fn valley_digest(state: &ValleyState) -> ValleyDigest {
    let mut days_h = Fnv1a64::new();
    days_h.write_u64(state.days.len() as u64);
    for day in &state.days {
        hash_day_summary(&mut days_h, day);
    }
    let days = days_h.finish();

    let mut totals_h = Fnv1a64::new();
    hash_totals(&mut totals_h, &state.totals);
    let totals = totals_h.finish();

    let mut combined_h = Fnv1a64::new();
    combined_h.write_u64(days);
    combined_h.write_u64(totals);
    combined_h.write_i64(state.minute.0);
    combined_h.write_u64(state.foragers.len() as u64);
    for p in &state.foragers {
        combined_h.write_bool(p.alive);
        combined_h.write_i32(p.position.x.0);
        combined_h.write_i32(p.position.y.0);
        combined_h.write_i32(p.energy_kcal.0);
        combined_h.write_i32(p.water_deficit_ml.0);
        combined_h.write_i32(p.wood.0);
        combined_h.write_i32(p.log);
        combined_h.write_i32(p.stone);
        combined_h.write_i64(store_kcal(&p.store));
    }
    ValleyDigest {
        days,
        totals,
        combined: combined_h.finish(),
    }
}
