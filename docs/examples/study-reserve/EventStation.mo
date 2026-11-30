package EventStation
  model Battery
    parameter Real threshold(unit="1") = 0.2;
    parameter Real capacity(unit="J") = 20000;
    input Real loadPower(unit="W");
    output Real charge(unit="1", start=0.285, fixed=true);
    output Boolean low;
  equation
    der(charge) = -loadPower / capacity;
    low = charge <= threshold;
  end Battery;

  model ReserveBattery
    extends Battery;
    parameter Real reserveThreshold(unit="1") = 0.1;
    output Boolean atReserve;
  equation
    atReserve = charge <= reserveThreshold;
  end ReserveBattery;

  model Load
    input Real requestedPower(unit="W");
    output Real actualPower(unit="W");
  equation
    actualPower = max(0, requestedPower);
  end Load;
end EventStation;
