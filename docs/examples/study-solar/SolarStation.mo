package SolarStation
  model SolarBattery
    parameter Real capacity(unit="J") = 20000;
    parameter Real solarPower(unit="W") = 20;
    parameter Real threshold(unit="1") = 0.2;
    parameter Real criticalThreshold(unit="1") = 0.12;
    parameter Real resumeThreshold(unit="1") = 0.28;
    parameter Real targetThreshold(unit="1") = 0.28;
    input Real loadPower(unit="W");
    output Real charge(unit="1", start=0.285, fixed=true);
    output Boolean low;
    output Boolean critical;
    output Boolean recovered;
    output Boolean atTarget;
  equation
    der(charge) = (solarPower - loadPower) / capacity;
    low = charge <= threshold;
    critical = charge <= criticalThreshold;
    recovered = charge >= resumeThreshold;
    atTarget = charge >= targetThreshold;
  end SolarBattery;
end SolarStation;
